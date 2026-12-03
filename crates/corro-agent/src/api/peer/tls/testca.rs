//! A test CA that issues the credentials that the kubelet would write into a
//! pod's `podCertificate` volume, and directories that the tests update the
//! way the kubelet updates a projected volume.

use camino::{Utf8Path, Utf8PathBuf};
use corro_types::config::{BroadcastConfig, GossipConfig, TlsConfig, TlsMode};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, SanType, SignatureAlgorithm, PKCS_ECDSA_P384_SHA384,
};
use tempfile::TempDir;
use time::{Duration, OffsetDateTime};

pub const CATALOG: &str = "spiffe://library.liken.sh/ns/default/store/catalog";
pub const PROGRESS: &str = "spiffe://library.liken.sh/ns/default/store/progress";
pub const OTHER_NAMESPACE: &str = "spiffe://library.liken.sh/ns/other/store/catalog";

pub struct TestCa {
    pub pem: String,
    issuer: Issuer<'static, KeyPair>,
}

impl TestCa {
    pub fn p384() -> Self {
        Self::signing_with(&PKCS_ECDSA_P384_SHA384)
    }

    pub fn ml_dsa_87() -> Self {
        Self::signing_with(&rcgen::PKCS_ML_DSA_87)
    }

    fn signing_with(alg: &'static SignatureAlgorithm) -> Self {
        let key = KeyPair::generate_for(alg).unwrap();
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(DnType::CommonName, "test gossip CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let cert = params.self_signed(&key).unwrap();
        Self {
            pem: cert.pem(),
            issuer: Issuer::new(params, key),
        }
    }

    /// A credential bundle as the kubelet writes one: the P-384 key, then
    /// the certificate, with the identity as its URI SAN and both the server
    /// and the client usages.
    pub fn credential(&self, uri_san: &str, lifetime: Duration) -> String {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let mut params = CertificateParams::default();
        params.subject_alt_names = vec![SanType::URI(uri_san.to_string().try_into().unwrap())];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        params.not_before = OffsetDateTime::now_utc() - Duration::minutes(1);
        params.not_after = OffsetDateTime::now_utc() + lifetime;
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        format!("{}{}", key.serialize_pem(), cert.pem())
    }
}

/// A directory that changes the way the kubelet changes a projected volume.
/// Each file is a symlink into `..data`, and `..data` is a symlink to a
/// directory of one version of the files. An update writes a new version's
/// directory and renames a new `..data` symlink over the old one.
pub struct ProjectedDir {
    pub path: Utf8PathBuf,
    version: u32,
}

impl ProjectedDir {
    pub fn new(path: Utf8PathBuf, files: &[(&str, &str)]) -> Self {
        std::fs::create_dir_all(&path).unwrap();
        let mut dir = Self { path, version: 0 };
        dir.update(files);
        for (name, _) in files {
            std::os::unix::fs::symlink(format!("..data/{name}"), dir.path.join(name)).unwrap();
        }
        dir
    }

    pub fn update(&mut self, files: &[(&str, &str)]) {
        self.version += 1;
        let version = format!("..version-{}", self.version);
        std::fs::create_dir(self.path.join(&version)).unwrap();
        for (name, content) in files {
            std::fs::write(self.path.join(&version).join(name), content).unwrap();
        }
        let tmp = self.path.join("..data_tmp");
        std::os::unix::fs::symlink(&version, &tmp).unwrap();
        std::fs::rename(&tmp, self.path.join("..data")).unwrap();
        if self.version > 1 {
            std::fs::remove_dir_all(self.path.join(format!("..version-{}", self.version - 1)))
                .unwrap();
        }
    }
}

/// One agent's mounts: its credential and the CA bundle, each in its own
/// projected directory, and the gossip configuration that names them.
pub struct Mounts {
    _dir: TempDir,
    pub credentials: ProjectedDir,
    pub trust: ProjectedDir,
    pub tls: TlsConfig,
}

impl Mounts {
    pub fn new(credential: &str, ca_pem: &str, peer_uri_san: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let base = Utf8Path::from_path(dir.path()).unwrap().to_path_buf();
        let credentials =
            ProjectedDir::new(base.join("credentials"), &[("credentials.pem", credential)]);
        let trust = ProjectedDir::new(base.join("trust"), &[("ca.pem", ca_pem)]);
        let tls = TlsConfig {
            cert_file: credentials.path.join("credentials.pem"),
            key_file: credentials.path.join("credentials.pem"),
            ca_file: Some(trust.path.join("ca.pem")),
            insecure: false,
            client: None,
            key_exchange_groups: corro_types::config::default_key_exchange_groups(),
            mode: Some(TlsMode::Mutual),
            peer_uri_san: Some(peer_uri_san.into()),
        };
        Self {
            _dir: dir,
            credentials,
            trust,
            tls,
        }
    }
}

pub fn gossip_config(tls: Option<TlsConfig>) -> GossipConfig {
    GossipConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        external_addr: None,
        client_addr: None,
        client_addr_v4: None,
        client_addr_v6: None,
        bootstrap: vec![],
        allow_mixed_ip: false,
        plaintext: tls.is_none(),
        tls,
        max_mtu: None,
        idle_timeout_secs: 30,
        remove_down_after_secs: 60,
        restore_members: true,
        disable_gso: false,
        member_id: None,
        compression: None,
        broadcast: BroadcastConfig::Gossip,
    }
}
