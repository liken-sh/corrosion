use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use bytes::{Buf, BytesMut};

use quinn_proto::{
    crypto::{self, CryptoError, HeaderKey},
    transport_parameters, ConnectionId, Side, TransportError,
};
use seahash::SeaHasher;
use tracing::{error, trace};

/// Sets up a basic [`quinn::ServerConfig`] for use with plaintext cryptography.
///
/// # Examples
///
/// ```
/// let server = quinn::Endpoint::server(quinn_plaintext::server_config(), "[::]:0".parse().expect("failed to parse address"));
/// ```
pub fn server_config() -> quinn_proto::ServerConfig {
    quinn_proto::ServerConfig::with_crypto(Arc::new(PlaintextServerConfig::new()))
}

/// Sets up a basic [`quinn::ClientConfig`] for use with plaintext cryptography.
///  
/// # Examples
///
/// ```no_run
/// let mut client = quinn::Endpoint::client("[::]:0".parse().expect("failed to parse address")).expect("failed to create client");
/// client.set_default_client_config(quinn_plaintext::client_config());
/// ```
pub fn client_config() -> quinn_proto::ClientConfig {
    quinn_proto::ClientConfig::new(Arc::new(PlaintextClientConfig::new()))
}

pub struct PlaintextHeaderKey {
    side: Side,
}

impl PlaintextHeaderKey {
    pub fn new(side: Side) -> Self {
        Self { side }
    }
}

impl HeaderKey for PlaintextHeaderKey {
    fn decrypt(&self, pn_offset: usize, packet: &mut [u8]) {
        trace!(side = ?self.side, "HeaderKey::decrypt pn_offset: {pn_offset}");
        trace!(side = ?self.side, "packet: {packet:?}");
        // do nothing
    }

    fn encrypt(&self, pn_offset: usize, packet: &mut [u8]) {
        trace!(side = ?self.side, "HeaderKey::encrypt pn_offset: {pn_offset}");
        trace!(side = ?self.side, "packet: {packet:?}");
        // do nothing
    }

    fn sample_size(&self) -> usize {
        trace!(side = ?self.side, "HeaderKey::sample_size");
        0
    }
}

pub struct PlaintextPacketKey {
    side: Side,
}

impl PlaintextPacketKey {
    fn new(side: Side) -> Self {
        Self { side }
    }
}

#[derive(Default)]
pub struct PlaintextClientConfig;

impl PlaintextClientConfig {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Default)]
pub struct PlaintextServerConfig;

impl PlaintextServerConfig {
    pub fn new() -> Self {
        Self
    }
}

fn crypto_keys(side: Side) -> crypto::Keys {
    crypto::Keys {
        header: crypto_header_keypair(side),
        packet: crypto_packet_keypair(side),
    }
}

fn crypto_header_keypair(side: Side) -> crypto::KeyPair<Box<dyn crypto::HeaderKey>> {
    crypto::KeyPair {
        local: Box::new(PlaintextHeaderKey::new(side)),
        remote: Box::new(PlaintextHeaderKey::new(side)),
    }
}

fn crypto_packet_keypair(side: Side) -> crypto::KeyPair<Box<dyn crypto::PacketKey>> {
    crypto::KeyPair {
        local: Box::new(PlaintextPacketKey::new(side)),
        remote: Box::new(PlaintextPacketKey::new(side)),
    }
}

/// A plaintext session which does not perform packet encryption/decryption
pub struct PlaintextSession {
    side: Side,
    params: transport_parameters::TransportParameters,
    peer_params: Option<transport_parameters::TransportParameters>,
    wrote_transporter_params: bool,
    initial_keys: Option<crypto::Keys>,
    handshake_keys: Option<crypto::Keys>,
}

impl PlaintextSession {
    fn new(side: Side, params: transport_parameters::TransportParameters) -> Self {
        Self {
            side,
            params,
            peer_params: None,
            wrote_transporter_params: false,
            initial_keys: Some(crypto_keys(side)),
            handshake_keys: Some(crypto_keys(side)),
        }
    }
}

// forward all calls to inner except those related to packet encryption/decryption
impl crypto::Session for PlaintextSession {
    fn initial_keys(&self, dst_cid: &ConnectionId, _side: Side) -> crypto::Keys {
        trace!(side = ?self.side, "initial_keys dst_cid: {dst_cid}");
        crypto_keys(self.side)
    }

    fn handshake_data(&self) -> Option<Box<dyn std::any::Any>> {
        trace!(side = ?self.side, "handshake_data");
        self.peer_params
            .map(|tp| Box::new(tp) as Box<dyn std::any::Any>)
    }

    fn peer_identity(&self) -> Option<Box<dyn std::any::Any>> {
        trace!(side = ?self.side, "peer_identity");
        None
    }

    fn early_crypto(&self) -> Option<(Box<dyn crypto::HeaderKey>, Box<dyn crypto::PacketKey>)> {
        trace!(side = ?self.side, "early_crypto");
        None
    }

    fn early_data_accepted(&self) -> Option<bool> {
        trace!(side = ?self.side, "early_data_accepted");
        Some(false)
    }

    fn is_handshaking(&self) -> bool {
        trace!(side = ?self.side, "is_handshaking");
        self.peer_params.is_none()
            || !self.wrote_transporter_params
                && (self.initial_keys.is_some() || self.handshake_keys.is_some())
    }

    fn read_handshake(&mut self, mut buf: &[u8]) -> Result<bool, TransportError> {
        trace!(side = ?self.side, "read_handshake {buf:?}");

        // The bytes come from the peer, so a parse error refuses this
        // connection. quinn reads the handshake while it holds the
        // endpoint's lock, and a panic here would poison that lock and stop
        // the endpoint for every peer.
        if self.peer_params.is_none() {
            self.peer_params = Some(transport_parameters::TransportParameters::read(
                self.side, &mut buf,
            )?);
        }
        Ok(true)
    }

    fn transport_parameters(
        &self,
    ) -> Result<Option<transport_parameters::TransportParameters>, TransportError> {
        trace!(side = ?self.side, "transport_parameters");
        Ok(self.peer_params)
    }

    fn write_handshake(&mut self, buf: &mut Vec<u8>) -> Option<crypto::Keys> {
        if self.side.is_client() && !self.wrote_transporter_params {
            self.params.write(buf);
            self.wrote_transporter_params = true;
            trace!("wrote data: {buf:?}");
        }

        trace!(side = ?self.side, "write_handshake");

        match self.initial_keys.take().or_else(|| {
            self.handshake_keys.take().map(|k| {
                if self.side.is_server() && !self.wrote_transporter_params {
                    self.params.write(buf);
                    self.wrote_transporter_params = true;
                    trace!("wrote data: {buf:?}");
                }
                trace!("taking handshake keys");
                k
            })
        }) {
            Some(k) => Some(k),
            None => {
                trace!("returning None");
                None
            }
        }
    }

    fn next_1rtt_keys(&mut self) -> Option<crypto::KeyPair<Box<dyn crypto::PacketKey>>> {
        trace!(side = ?self.side, "next_1rtt_keys");
        Some(crypto_packet_keypair(self.side))
    }

    fn is_valid_retry(&self, orig_dst_cid: &ConnectionId, _header: &[u8], _payload: &[u8]) -> bool {
        trace!(side = ?self.side, "is_valid_retry orig_dst_cid: {orig_dst_cid}");
        true
    }

    fn export_keying_material(
        &self,
        _output: &mut [u8],
        _label: &[u8],
        _context: &[u8],
    ) -> Result<(), crypto::ExportKeyingMaterialError> {
        trace!(side = ?self.side, "export_keying_material");
        Ok(())
    }
}

impl crypto::ClientConfig for PlaintextClientConfig {
    fn start_session(
        self: std::sync::Arc<Self>,
        version: u32,
        server_name: &str,
        params: &transport_parameters::TransportParameters,
    ) -> Result<Box<dyn crypto::Session>, quinn_proto::ConnectError> {
        trace!("ClientConfig::start_session version: {version}, server_name: {server_name}, params: {params:?}");
        Ok(Box::new(PlaintextSession::new(Side::Client, *params)))
    }
}

impl crypto::ServerConfig for PlaintextServerConfig {
    fn initial_keys(
        &self,
        version: u32,
        dst_cid: &ConnectionId,
    ) -> Result<crypto::Keys, crypto::UnsupportedVersion> {
        trace!("ServerConfig::initial_keys version: {version}, dst_cid: {dst_cid:?}, side: Server");
        Ok(crypto_keys(Side::Server))
    }

    fn retry_tag(&self, version: u32, orig_dst_cid: &ConnectionId, packet: &[u8]) -> [u8; 16] {
        trace!("ServerConfig::retry_tag version: {version}, orig_dst_cid: {orig_dst_cid:?}, packet: {packet:?}");

        [0u8; 16]
    }

    fn start_session(
        self: Arc<Self>,
        version: u32,
        params: &transport_parameters::TransportParameters,
    ) -> Box<dyn crypto::Session> {
        trace!("ServerConfig::start_session version: {version}, params: {params:?}");
        Box::new(PlaintextSession::new(Side::Server, *params))
    }
}

// forward all calls to inner except those related to packet encryption/decryption
impl crypto::PacketKey for PlaintextPacketKey {
    fn encrypt(&self, packet: u64, buf: &mut [u8], header_len: usize) {
        trace!(side = ?self.side, "PacketKey::encrypt packet: {packet}, header_len: {header_len}");
        let (header, payload_tag) = buf.split_at_mut(header_len);
        trace!(side = ?self.side, "header: {header:?}");
        trace!(side = ?self.side, "payload_tag: {payload_tag:?}");
        let (payload, tag_storage) = payload_tag.split_at_mut(payload_tag.len() - self.tag_len());
        trace!("tag_storage: {tag_storage:?}");
        let mut hasher = SeaHasher::default();
        header.hash(&mut hasher);
        payload.hash(&mut hasher);
        let checksum = hasher.finish();
        trace!("checksum: {checksum:?}");
        tag_storage.copy_from_slice(&checksum.to_be_bytes());
        trace!("tag_storage (after put): {tag_storage:?}");
        // do nothing
    }

    fn decrypt(
        &self,
        packet: u64,
        header: &[u8],
        payload: &mut BytesMut,
    ) -> Result<(), CryptoError> {
        trace!(side = ?self.side, "PacketKey::decrypt packet: {packet}, header: {header:?}");

        // The Length field of a long header comes from the peer, and it can
        // leave fewer bytes than a tag. quinn decrypts while it holds the
        // endpoint's lock, so a panic here would stop the endpoint for every
        // peer. A packet that is too short is dropped like any packet whose
        // tag does not match.
        let Some(payload_len) = payload.len().checked_sub(self.tag_len()) else {
            error!(side = ?self.side, "packet of {} bytes is shorter than a tag", payload.len());
            return Err(CryptoError);
        };
        let mut tag_storage = payload.split_off(payload_len);

        trace!(side = ?self.side, "payload: {:?}", payload.as_ref());
        trace!(side = ?self.side, "tag_storage: {:?}", tag_storage.as_ref());

        let mut hasher = SeaHasher::default();
        header.hash(&mut hasher);
        payload.hash(&mut hasher);
        let checksum = hasher.finish();

        let expected = tag_storage.get_u64();
        if checksum != expected {
            error!(side = ?self.side, "checksum mismatch, expected {expected}, got: {checksum}");
            return Err(CryptoError);
        }

        // do nothing
        Ok(())
    }

    fn tag_len(&self) -> usize {
        trace!(side = ?self.side, "PacketKey::tag_len");
        8
    }

    fn confidentiality_limit(&self) -> u64 {
        trace!(side = ?self.side, "PacketKey::confidentiality_limit");
        u64::MAX
    }

    fn integrity_limit(&self) -> u64 {
        trace!(side = ?self.side, "PacketKey::integrity_limit");
        1 << 36
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn_proto::crypto::PacketKey;

    #[tokio::test]
    async fn basic_test() {
        _ = tracing_subscriber::fmt::try_init();

        let server_config =
            quinn::ServerConfig::with_crypto(Arc::new(PlaintextServerConfig::new()));
        let server = quinn::Endpoint::server(server_config, "127.0.0.1:0".parse().unwrap())
            .expect("could not create endpoint server");

        let addr = server
            .local_addr()
            .expect("could not get server local addr");

        let test_data = b"hello world";

        let server_fut = async move {
            println!("server waiting to accept...");
            let connecting = server.accept().await.expect("did not accept a conn!");
            println!("accepted: {connecting:?}");
            let conn = connecting
                .await
                .expect("could not complete connection accept");

            println!("completed accept: {conn:?}");

            let mut recv = conn
                .accept_uni()
                .await
                .expect("could not accept uni stream");

            println!("ACCEPTED UNI STREAM");

            let mut b = vec![0u8; test_data.len()];
            recv.read_exact(&mut b)
                .await
                .expect("could not test string");

            b
        };

        let client_fut = async move {
            let client_config = quinn::ClientConfig::new(Arc::new(PlaintextClientConfig::new()));
            let client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap())
                .expect("could not create endpoint client");

            let conn = client
                .connect_with(client_config, addr, "plaintext.test")
                .expect("could not create connection future")
                .await
                .expect("could not connect to server");

            println!("OPENING UNI STREAM");

            let mut send = conn.open_uni().await.unwrap();

            println!("opened a unidirectional stream");

            send.write_all(test_data).await.unwrap();
            send.finish().unwrap();
            send.stopped().await.unwrap();
        };

        let (buf, _) = tokio::join!(server_fut, client_fut);

        assert_eq!(buf, test_data);
    }

    /// A client session that sends bytes that do not parse as transport
    /// parameters in its first handshake message, and is otherwise a
    /// plaintext session.
    struct MalformedSession(PlaintextSession);

    impl crypto::Session for MalformedSession {
        fn initial_keys(&self, dst_cid: &ConnectionId, side: Side) -> crypto::Keys {
            self.0.initial_keys(dst_cid, side)
        }
        fn handshake_data(&self) -> Option<Box<dyn std::any::Any>> {
            self.0.handshake_data()
        }
        fn peer_identity(&self) -> Option<Box<dyn std::any::Any>> {
            self.0.peer_identity()
        }
        fn early_crypto(&self) -> Option<(Box<dyn HeaderKey>, Box<dyn crypto::PacketKey>)> {
            self.0.early_crypto()
        }
        fn early_data_accepted(&self) -> Option<bool> {
            self.0.early_data_accepted()
        }
        fn is_handshaking(&self) -> bool {
            self.0.is_handshaking()
        }
        fn read_handshake(&mut self, buf: &[u8]) -> Result<bool, TransportError> {
            self.0.read_handshake(buf)
        }
        fn transport_parameters(
            &self,
        ) -> Result<Option<transport_parameters::TransportParameters>, TransportError> {
            self.0.transport_parameters()
        }
        fn write_handshake(&mut self, buf: &mut Vec<u8>) -> Option<crypto::Keys> {
            if !self.0.wrote_transporter_params {
                // Parameter 0x01 (max_idle_timeout) with a length of 8 and
                // one byte of value.
                buf.extend_from_slice(&[0x01, 0x08, 0x00]);
                self.0.wrote_transporter_params = true;
            }
            self.0.write_handshake(buf)
        }
        fn next_1rtt_keys(&mut self) -> Option<crypto::KeyPair<Box<dyn crypto::PacketKey>>> {
            self.0.next_1rtt_keys()
        }
        fn is_valid_retry(
            &self,
            orig_dst_cid: &ConnectionId,
            header: &[u8],
            payload: &[u8],
        ) -> bool {
            self.0.is_valid_retry(orig_dst_cid, header, payload)
        }
        fn export_keying_material(
            &self,
            output: &mut [u8],
            label: &[u8],
            context: &[u8],
        ) -> Result<(), crypto::ExportKeyingMaterialError> {
            self.0.export_keying_material(output, label, context)
        }
    }

    struct MalformedClientConfig;

    impl crypto::ClientConfig for MalformedClientConfig {
        fn start_session(
            self: Arc<Self>,
            _version: u32,
            _server_name: &str,
            params: &transport_parameters::TransportParameters,
        ) -> Result<Box<dyn crypto::Session>, quinn_proto::ConnectError> {
            Ok(Box::new(MalformedSession(PlaintextSession::new(
                Side::Client,
                *params,
            ))))
        }
    }

    // A server that reads malformed transport parameters refuses that one
    // connection and keeps accepting others. quinn reads the handshake while
    // it holds the endpoint's lock, so a panic there would poison the lock
    // and stop every later connection.
    #[tokio::test]
    async fn malformed_transport_parameters_refuse_one_connection() {
        _ = tracing_subscriber::fmt::try_init();

        let server = quinn::Endpoint::server(server_config(), "127.0.0.1:0".parse().unwrap())
            .expect("could not create endpoint server");
        let addr = server.local_addr().unwrap();

        tokio::spawn({
            let server = server.clone();
            async move {
                while let Some(incoming) = server.accept().await {
                    tokio::spawn(async move {
                        if let Ok(conn) = incoming.await {
                            conn.closed().await;
                        }
                    });
                }
            }
        });

        let client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();

        let malformed = client
            .connect_with(
                quinn::ClientConfig::new(Arc::new(MalformedClientConfig)),
                addr,
                "plaintext.test",
            )
            .unwrap();
        let refused = tokio::time::timeout(std::time::Duration::from_secs(5), malformed)
            .await
            .expect("the server neither accepted nor refused the malformed connection");
        assert!(refused.is_err(), "the server accepted malformed parameters");

        let wellformed = client
            .connect_with(client_config(), addr, "plaintext.test")
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), wellformed)
            .await
            .expect("the server stopped accepting connections")
            .expect("the server refused a well-formed connection");
    }

    /// An Initial packet of QUIC version 1 with no protection, as a plaintext
    /// peer sends one, whose Length field covers `pn_len` bytes of packet
    /// number and `length - pn_len` bytes of payload and tag. The datagram is
    /// padded to the 1200 bytes that a server requires of an Initial.
    fn initial_datagram(pn_len: u8, length: u8) -> Vec<u8> {
        let mut datagram = vec![0xC0 | (pn_len - 1), 0, 0, 0, 1, 8];
        datagram.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        datagram.extend_from_slice(&[0, 0, length]);
        datagram.resize(1200, 0);
        datagram
    }

    /// Connects a well-formed client and sends it a message on a stream, and
    /// returns what the server read.
    async fn exchange(server: &quinn::Endpoint, client: &quinn::Endpoint) -> Vec<u8> {
        let addr = server.local_addr().unwrap();
        let serve = async {
            // Each crafted Initial that came first is an incoming
            // connection that fails to authenticate.
            let conn = loop {
                if let Ok(conn) = server.accept().await.unwrap().await {
                    break conn;
                }
            };
            let mut recv = conn.accept_uni().await.unwrap();
            recv.read_to_end(64).await.unwrap()
        };
        let send = async {
            let conn = client
                .connect_with(client_config(), addr, "plaintext.test")
                .unwrap()
                .await
                .unwrap();
            let mut send = conn.open_uni().await.unwrap();
            send.write_all(b"gossip").await.unwrap();
            send.finish().unwrap();
            send.stopped().await.unwrap();
        };
        let (read, _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(serve, send)
        })
        .await
        .expect("the server stopped accepting connections");
        read
    }

    // An Initial whose payload is shorter than the 8-byte tag, or whose tag
    // does not match, is dropped, and the server keeps accepting. The
    // lengths cover a packet number with no payload, a payload shorter than
    // the tag, a payload that is only a tag, and a payload with a wrong tag.
    #[tokio::test]
    async fn short_or_corrupt_initials_are_dropped() {
        _ = tracing_subscriber::fmt::try_init();

        let server = quinn::Endpoint::server(server_config(), "127.0.0.1:0".parse().unwrap())
            .expect("could not create endpoint server");
        let client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();

        for pn_len in 1..=4u8 {
            for length in pn_len..=pn_len + 16 {
                socket
                    .send_to(&initial_datagram(pn_len, length), addr)
                    .unwrap();
            }
        }

        assert_eq!(exchange(&server, &client).await, b"gossip");
    }

    // decrypt refuses each payload that is shorter than the 8-byte tag. It
    // serves every packet space, so this covers the Handshake and 1-RTT
    // packets of an established connection as well as an Initial.
    #[test]
    fn decrypt_refuses_a_payload_shorter_than_a_tag() {
        let key = PlaintextPacketKey::new(Side::Server);
        for len in 0..key.tag_len() {
            let mut payload = BytesMut::from(&vec![0u8; len][..]);
            assert!(
                key.decrypt(0, &[0xC0], &mut payload).is_err(),
                "{len} bytes"
            );
        }
    }
}
