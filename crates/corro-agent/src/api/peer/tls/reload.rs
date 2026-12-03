//! Reloads the credential and the CA bundle when the kubelet replaces them,
//! and closes each connection whose peer certificate the agent no longer
//! accepts.
//!
//! The kubelet writes a projected volume as a directory of symlinks into
//! `..data`, and replaces every file at once by renaming a new `..data` over
//! the old one. The agent watches each mount directory with inotify, and
//! reads every file again on each event. It opens the watch before it reads
//! the files the first time, so a replacement during the first read is not
//! lost.

use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, SystemTime};

use camino::Utf8PathBuf;
use corro_types::config::{GossipConfig, TlsConfig};
use futures::StreamExt;
use inotify::{EventStream, Inotify, WatchMask};
use rustls::pki_types::{CertificateDer, UnixTime};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::identity::{GossipTls, PeerRole};

/// Counts what the agent read from its files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Generation {
    /// Reads that parsed.
    pub reloads: u64,
    /// Reads that parsed and changed the CAs.
    pub bundles: u64,
    /// Reads that failed, after which the agent kept what it read before.
    pub failures: u64,
}

/// The application error code of a connection that the agent closes because
/// its peer's certificate expired or no longer chains to a CA.
pub const CLOSE_PEER_UNTRUSTED: u32 = 0x1001;

/// The settings that identify one agent's gossip TLS. An agent's server
/// endpoint and each of its client endpoints read the same files, and share
/// one `GossipTls` and one watch.
#[derive(PartialEq, Eq)]
struct Key {
    cert_file: Utf8PathBuf,
    key_file: Utf8PathBuf,
    ca_file: Option<Utf8PathBuf>,
    peer_uri_san: Option<String>,
    key_exchange_groups: String,
}

impl From<&TlsConfig> for Key {
    fn from(tls: &TlsConfig) -> Self {
        Self {
            cert_file: tls.cert_file.clone(),
            key_file: tls.key_file.clone(),
            ca_file: tls.ca_file.clone(),
            peer_uri_san: tls.peer_uri_san.clone(),
            key_exchange_groups: tls.key_exchange_groups.clone(),
        }
    }
}

type Shared = Vec<(Key, Weak<GossipTls>)>;

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Default::default);

impl GossipTls {
    /// The `GossipTls` of these settings, which watches its files.
    pub fn shared(tls: &TlsConfig) -> eyre::Result<Arc<Self>> {
        let key = Key::from(tls);
        let mut shared = SHARED.lock().unwrap();
        shared.retain(|(_, weak)| weak.strong_count() > 0);
        if let Some(found) = shared
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, weak)| weak.upgrade())
        {
            return Ok(found);
        }

        let mut dirs = vec![];
        for file in [
            Some(&tls.cert_file),
            Some(&tls.key_file),
            tls.ca_file.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let dir = watched_dir(file);
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        let events = open_watch(&dirs)?;
        let gossip_tls = Arc::new(Self::new(tls)?);
        tokio::spawn(watch(
            Arc::downgrade(&gossip_tls),
            gossip_tls.stop.clone(),
            dirs,
            events,
        ));
        shared.push((key, Arc::downgrade(&gossip_tls)));
        Ok(gossip_tls)
    }

    /// The shared `GossipTls` of an agent whose gossip uses a `tls.mode`.
    pub fn for_config(config: &GossipConfig) -> eyre::Result<Option<Arc<Self>>> {
        match &config.tls {
            Some(tls) if !config.plaintext && tls.mode.is_some() => Ok(Some(Self::shared(tls)?)),
            _ => Ok(None),
        }
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Generation> {
        self.generation.subscribe()
    }

    /// Reads every file again. A new key and new CAs take effect at the next
    /// handshake. When a file does not parse, the agent keeps what it read
    /// before, because the kubelet can still be writing the file, and an
    /// agent with no credential cannot gossip at all.
    pub fn reload(&self) {
        match super::identity::read(
            &self.cert_file,
            &self.key_file,
            &self.ca_file,
            &self.provider,
        ) {
            Ok(loaded) => {
                super::metrics::loaded(&loaded);
                let bundle_changed = loaded.ca_ders != self.loaded.load().ca_ders;
                self.loaded.store(Arc::new(loaded));
                self.generation.send_modify(|g| {
                    g.reloads += 1;
                    if bundle_changed {
                        g.bundles += 1;
                    }
                });
                debug!(bundle_changed, "read the gossip TLS files again");
            }
            Err(e) => {
                warn!("kept the gossip TLS files read before: {e}");
                metrics::counter!("corro.gossip.tls.reload.failures").increment(1);
                self.generation.send_modify(|g| g.failures += 1);
            }
        }
    }

    /// Closes the connection when its peer's certificate expires, and when
    /// new CAs no longer verify it. A peer verifies only at the handshake, so
    /// without this a connection would outlive the certificate and the CA
    /// that admitted it. `role` is the peer's side of the handshake.
    pub fn track(self: &Arc<Self>, conn: quinn::Connection, role: PeerRole) {
        let open = super::metrics::OpenConnection::new(&conn, role);
        let Some(certs) = conn
            .peer_identity()
            .and_then(|id| id.downcast::<Vec<CertificateDer<'static>>>().ok())
        else {
            // A plaintext connection of a permissive agent has no
            // certificate to watch, and is counted until it closes.
            tokio::spawn(async move {
                conn.closed().await;
                drop(open);
            });
            return;
        };
        let Some(end_entity) = certs.first().cloned() else {
            return;
        };
        let expires_in = not_after(&end_entity)
            .and_then(|t| t.duration_since(SystemTime::now()).ok())
            .unwrap_or_default();
        let tls = self.clone();
        let mut generation = self.subscribe();
        tokio::spawn(async move {
            let _open = open;
            let expiry = tokio::time::sleep(expires_in);
            tokio::pin!(expiry);
            let mut bundles = generation.borrow_and_update().bundles;
            loop {
                tokio::select! {
                    _ = conn.closed() => return,
                    _ = &mut expiry => {
                        info!(peer = %conn.remote_address(), "closing a gossip connection: the peer's certificate expired");
                        conn.close(CLOSE_PEER_UNTRUSTED.into(), b"peer certificate expired");
                        metrics::counter!("corro.gossip.tls.connections.closed", "reason" => "expired").increment(1);
                        return;
                    }
                    changed = generation.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let current = generation.borrow_and_update().bundles;
                        if current == bundles {
                            continue;
                        }
                        bundles = current;
                        if let Err(e) = tls.verify_peer(&end_entity, &certs[1..], role, UnixTime::now()) {
                            info!(peer = %conn.remote_address(), "closing a gossip connection: the new CAs refuse the peer's certificate: {e}");
                            conn.close(CLOSE_PEER_UNTRUSTED.into(), b"peer certificate no longer verifies");
                            metrics::counter!("corro.gossip.tls.connections.closed", "reason" => "untrusted").increment(1);
                            return;
                        }
                    }
                }
            }
        });
    }
}

/// When a certificate expires. A certificate that does not parse has no
/// time, and its connection closes at once.
fn not_after(der: &CertificateDer<'_>) -> Option<SystemTime> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    let secs = u64::try_from(cert.validity().not_after.timestamp()).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

/// The directory that inotify watches for a file. The kubelet replaces a
/// projected file by renaming a symlink in its directory, so the agent
/// watches the directory and not the file.
pub(super) fn watched_dir(file: &camino::Utf8Path) -> Utf8PathBuf {
    match file.parent() {
        Some(dir) if !dir.as_str().is_empty() => dir.to_path_buf(),
        _ => Utf8PathBuf::from("."),
    }
}

fn open_watch(dirs: &[Utf8PathBuf]) -> eyre::Result<EventStream<Vec<u8>>> {
    let inotify = Inotify::init()?;
    for dir in dirs {
        // MOVED_TO reports the kubelet's rename of `..data`. CLOSE_WRITE and
        // CREATE report a file that something else writes in place.
        inotify
            .watches()
            .add(
                dir,
                WatchMask::MOVED_TO | WatchMask::CLOSE_WRITE | WatchMask::CREATE,
            )
            .map_err(|e| eyre::eyre!("could not watch {dir}: {e}"))?;
    }
    Ok(inotify.into_event_stream(vec![0u8; 4096])?)
}

/// Reads the files again on each event. When the watch fails, it waits a
/// second, opens the watch again, and reads the files again, because the
/// failed watch can have missed a change.
async fn watch(
    tls: Weak<GossipTls>,
    stop: CancellationToken,
    dirs: Vec<Utf8PathBuf>,
    mut events: EventStream<Vec<u8>>,
) {
    loop {
        let event = tokio::select! {
            _ = stop.cancelled() => return,
            event = events.next() => event,
        };
        match event {
            Some(Ok(event)) => {
                // An overflow means that the kernel dropped events, and the
                // read below reads every file, so nothing is missed.
                if event.mask.contains(inotify::EventMask::Q_OVERFLOW) {
                    debug!("the gossip TLS watch overflowed");
                }
                let Some(tls) = tls.upgrade() else { return };
                tls.reload();
            }
            failed => {
                warn!(
                    "the watch of the gossip TLS files stopped: {:?}",
                    failed.map(|r| r.err())
                );
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                match open_watch(&dirs) {
                    Ok(reopened) => events = reopened,
                    Err(e) => {
                        warn!("could not watch the gossip TLS files again: {e}");
                        continue;
                    }
                }
                let Some(tls) = tls.upgrade() else { return };
                tls.reload();
            }
        }
    }
}
