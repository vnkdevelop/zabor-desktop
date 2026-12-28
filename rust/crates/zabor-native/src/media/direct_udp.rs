use crate::audio_mix::{AudioControls, AudioMixer, UllRxHandle};
use crate::chat_crypto::{canonical_public_jwk_string, ChatIdentity};
use crate::media::PeerLifetime;
use aes_gcm::aead::{AeadInPlace, KeyInit, Tag};
use aes_gcm::{Aes256Gcm, Nonce};
use hmac::{Hmac, Mac};
use p256::ecdh::diffie_hellman;
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::elliptic_curve::rand_core::OsRng;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use sha2::Sha256;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zabor_dsp::jitter::{
    UllCodec, UltraVoiceHeader, ULTRA_CTRL_UDP_SETUP, ULTRA_CTRL_UDP_SETUP_SIGNED,
    ULTRA_VOICE_CTRL_VERSION, ULTRA_VOICE_HEADER_LEN,
};
use zeroize::Zeroize;

pub const UDP_MAGIC: u8 = 0x5A;
pub const UDP_TYPE_VOICE: u8 = 0x01;
pub const UDP_TYPE_PING: u8 = 0x02;
pub const UDP_TYPE_PONG: u8 = 0x03;
pub const UDP_HEADER_LEN: usize = 18;
pub const UDP_TAG_LEN: usize = 16;
pub const UDP_MAX_PACKET: usize = 576;
pub const UDP_CAND_HOST: u8 = 1;
pub const UDP_CAND_SRFLX: u8 = 2;
pub const UDP_CAND_PRFLX: u8 = 3;
pub const ROUTE_NONE: u8 = 0;
pub const ROUTE_DC: u8 = 1;
pub const ROUTE_UDP_HOST: u8 = 2;
pub const ROUTE_UDP_SRFLX: u8 = 3;
pub const ROUTE_DC_RELAY: u8 = 4;

const UDP_HEALTH_TIMEOUT_MS: u64 = 2_500;
const UDP_PROBE_FAST_MS: u64 = 50;
const UDP_PROBE_FAST_WINDOW_MS: u64 = 2_000;
const UDP_PROBE_KEEPALIVE_MS: u64 = 1_000;
const UDP_PROBE_RETRY_MS: u64 = 2_000;
const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const SETUP_MIN_LEN: usize = 2 + 16 + 33 + 1;
const UDP_SETUP_SIG_LEN: usize = 64;
const MAX_CANDIDATES: usize = 4;
const MAX_TX_COUNTER: u64 = u64::MAX - 1024;
const MAX_RX_PER_POLL: usize = 64;
const MAX_GCM_FAILS_PER_POLL: u32 = 4;
const SENT_PING_RING_LEN: usize = 16;

fn is_allowed_candidate_addr(addr: SocketAddr, allow_loopback: bool) -> bool {
    match addr {
        SocketAddr::V4(v4) => {
            let ip = v4.ip();
            let first = ip.octets()[0];
            v4.port() > 0
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && !ip.is_link_local()
                && first != 0
                && first < 240
                && (allow_loopback || !ip.is_loopback())
        }
        SocketAddr::V6(_) => false,
    }
}

type HmacSha256 = Hmac<Sha256>;

pub fn route_kind_str(code: u8) -> &'static str {
    match code {
        ROUTE_DC => "dc",
        ROUTE_UDP_HOST => "udp-host",
        ROUTE_UDP_SRFLX => "udp-srflx",
        ROUTE_DC_RELAY => "dc-relay",
        _ => "none",
    }
}

pub fn classify_ipv4_route(addr: SocketAddr) -> u8 {
    match addr {
        SocketAddr::V4(v4) => {
            let ip = v4.ip();
            if ip.is_private() || ip.is_loopback() || ip.is_link_local() {
                ROUTE_UDP_HOST
            } else {
                ROUTE_UDP_SRFLX
            }
        }
        SocketAddr::V6(_) => ROUTE_UDP_SRFLX,
    }
}

pub fn update_rtt_metrics(controls: &AudioControls, rtt_us: u32, route_kind: u8, from_udp: bool) {
    if rtt_us == 0 || rtt_us > 10_000_000 {
        return;
    }
    if !from_udp {
        let cur_route = controls.diagnostics_ull_route_kind.load(Ordering::Acquire);
        if cur_route == ROUTE_UDP_HOST || cur_route == ROUTE_UDP_SRFLX {
            return;
        }
    }
    let prev_rtt = controls.diagnostics_ull_p2p_rtt_us.load(Ordering::Acquire);
    let next_rtt = if prev_rtt == 0 {
        rtt_us
    } else {
        ((u64::from(prev_rtt) * 7 + u64::from(rtt_us)) / 8) as u32
    };
    let delta = rtt_us.abs_diff(prev_rtt);
    let prev_jit = controls.diagnostics_ull_p2p_jitter_us.load(Ordering::Acquire);
    let next_jit = if prev_rtt == 0 {
        0
    } else {
        ((u64::from(prev_jit) * 15 + u64::from(delta)) / 16) as u32
    };
    controls
        .diagnostics_ull_p2p_rtt_us
        .store(next_rtt, Ordering::Release);
    controls
        .diagnostics_ull_p2p_jitter_us
        .store(next_jit, Ordering::Release);
    controls
        .diagnostics_ull_route_kind
        .store(route_kind, Ordering::Release);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdpSetupPayload {
    pub nonce: [u8; 16],
    pub pubkey_sec1: [u8; 33],
    pub candidates: Vec<(u8, SocketAddr)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SetupAuthResult {
    VerifiedPinned,
    RejectedPinned,
    Unpinned,
}

pub struct DirectUdpIdentity {
    local_id: String,
    signing_key: SigningKey,
    peer_keys: RwLock<HashMap<String, VerifyingKey>>,
}

impl DirectUdpIdentity {
    pub fn local_id(&self) -> &str {
        &self.local_id
    }

    pub fn has_peer(&self, peer: &str) -> bool {
        self.peer_keys
            .read()
            .ok()
            .is_some_and(|map| map.contains_key(peer))
    }

    pub fn from_chat_identity(local_id: String, identity: &ChatIdentity) -> Option<Self> {
        let mut raw = identity.secret_key().to_bytes();
        let signing_key = SigningKey::from_slice(&raw).ok();
        raw.zeroize();
        Some(Self {
            local_id,
            signing_key: signing_key?,
            peer_keys: RwLock::new(HashMap::new()),
        })
    }

    pub fn set_peer_jwk(&self, peer: &str, raw_jwk: &str) -> bool {
        let Ok(canonical) = canonical_public_jwk_string(raw_jwk) else {
            return false;
        };
        let Ok(public) = PublicKey::from_jwk_str(&canonical) else {
            return false;
        };
        let encoded = public.to_encoded_point(false);
        let Ok(verifying) = VerifyingKey::from_sec1_bytes(encoded.as_bytes()) else {
            return false;
        };
        if let Ok(mut map) = self.peer_keys.write() {
            map.insert(peer.to_owned(), verifying);
            return true;
        }
        false
    }

    fn sign_setup(&self, recipient_id: &str, unsigned_body: &[u8]) -> [u8; UDP_SETUP_SIG_LEN] {
        let msg = setup_signing_input(&self.local_id, recipient_id, unsigned_body);
        let sig: Signature = self.signing_key.sign(&msg);
        let mut out = [0u8; UDP_SETUP_SIG_LEN];
        out.copy_from_slice(&sig.to_bytes());
        out
    }

    fn verify_peer_setup(
        &self,
        sender_id: &str,
        unsigned_body: &[u8],
        sig_bytes: Option<&[u8]>,
    ) -> SetupAuthResult {
        let verifying = self
            .peer_keys
            .read()
            .ok()
            .and_then(|map| map.get(sender_id).copied());
        let Some(verifying) = verifying else {
            return SetupAuthResult::Unpinned;
        };
        let Some(sig_bytes) = sig_bytes else {
            return SetupAuthResult::RejectedPinned;
        };
        let Ok(sig) = Signature::from_slice(sig_bytes) else {
            return SetupAuthResult::RejectedPinned;
        };
        let msg = setup_signing_input(sender_id, &self.local_id, unsigned_body);
        if verifying.verify(&msg, &sig).is_ok() {
            SetupAuthResult::VerifiedPinned
        } else {
            SetupAuthResult::RejectedPinned
        }
    }
}

fn setup_signing_input(sender_id: &str, recipient_id: &str, unsigned_body: &[u8]) -> Vec<u8> {
    let domain = b"zabor-ull-udp-setup-v1|";
    let mut out = Vec::with_capacity(
        domain.len() + 4 + sender_id.len() + 4 + recipient_id.len() + unsigned_body.len(),
    );
    out.extend_from_slice(domain);
    out.extend_from_slice(&(sender_id.len() as u32).to_le_bytes());
    out.extend_from_slice(sender_id.as_bytes());
    out.extend_from_slice(&(recipient_id.len() as u32).to_le_bytes());
    out.extend_from_slice(recipient_id.as_bytes());
    out.extend_from_slice(unsigned_body);
    out
}

pub fn encode_udp_setup(
    nonce: &[u8; 16],
    pubkey_sec1: &[u8; 33],
    candidates: &[(u8, SocketAddr)],
) -> Vec<u8> {
    encode_udp_setup_with_opcode(ULTRA_CTRL_UDP_SETUP, nonce, pubkey_sec1, candidates, 0)
}

fn encode_udp_setup_signed(
    identity: &DirectUdpIdentity,
    recipient_id: &str,
    nonce: &[u8; 16],
    pubkey_sec1: &[u8; 33],
    candidates: &[(u8, SocketAddr)],
) -> Vec<u8> {
    let mut out = encode_udp_setup_with_opcode(
        ULTRA_CTRL_UDP_SETUP_SIGNED,
        nonce,
        pubkey_sec1,
        candidates,
        UDP_SETUP_SIG_LEN,
    );
    let sig = identity.sign_setup(recipient_id, &out[2..]);
    out.extend_from_slice(&sig);
    out
}

fn encode_udp_setup_with_opcode(
    opcode: u8,
    nonce: &[u8; 16],
    pubkey_sec1: &[u8; 33],
    candidates: &[(u8, SocketAddr)],
    extra_cap: usize,
) -> Vec<u8> {
    let v4: Vec<(u8, Ipv4Addr, u16)> = candidates
        .iter()
        .filter_map(|&(kind, addr)| match addr {
            SocketAddr::V4(v4) => Some((kind, *v4.ip(), v4.port())),
            SocketAddr::V6(_) => None,
        })
        .take(MAX_CANDIDATES)
        .collect();
    let mut out = Vec::with_capacity(SETUP_MIN_LEN + v4.len() * 7 + extra_cap);
    out.push(ULTRA_VOICE_CTRL_VERSION);
    out.push(opcode);
    out.extend_from_slice(nonce);
    out.extend_from_slice(pubkey_sec1);
    out.push(v4.len() as u8);
    for (kind, ip, port) in v4 {
        out.push(kind);
        out.extend_from_slice(&ip.octets());
        out.extend_from_slice(&port.to_le_bytes());
    }
    out
}

pub fn decode_udp_setup(bytes: &[u8]) -> Option<UdpSetupPayload> {
    decode_udp_setup_inner(bytes, false).map(|(payload, _, _)| payload)
}

fn decode_udp_setup_inner(
    bytes: &[u8],
    allow_loopback: bool,
) -> Option<(UdpSetupPayload, &[u8], Option<&[u8]>)> {
    if bytes.len() < SETUP_MIN_LEN || bytes[0] != ULTRA_VOICE_CTRL_VERSION {
        return None;
    }
    let signed = match bytes[1] {
        ULTRA_CTRL_UDP_SETUP => false,
        ULTRA_CTRL_UDP_SETUP_SIGNED => true,
        _ => return None,
    };
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&bytes[2..18]);
    let mut pubkey_sec1 = [0u8; 33];
    pubkey_sec1.copy_from_slice(&bytes[18..51]);
    let count = usize::from(bytes[51]).min(MAX_CANDIDATES);
    let body_end = SETUP_MIN_LEN + count * 7;
    if bytes.len() < body_end {
        return None;
    }
    let sig = if signed {
        if bytes.len() < body_end + UDP_SETUP_SIG_LEN {
            return None;
        }
        Some(&bytes[body_end..body_end + UDP_SETUP_SIG_LEN])
    } else {
        None
    };
    let mut candidates = Vec::with_capacity(count);
    let mut pos = SETUP_MIN_LEN;
    for _ in 0..count {
        let kind = bytes[pos];
        let ip = Ipv4Addr::new(
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
            bytes[pos + 4],
        );
        let port = u16::from_le_bytes([bytes[pos + 5], bytes[pos + 6]]);
        pos += 7;
        let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
        if is_allowed_candidate_addr(addr, allow_loopback) {
            candidates.push((kind, addr));
        }
    }
    Some((
        UdpSetupPayload {
            nonce,
            pubkey_sec1,
            candidates,
        },
        &bytes[2..body_end],
        sig,
    ))
}

fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> Option<[u8; 32]> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(salt).ok()?;
    mac.update(ikm);
    let result = mac.finalize().into_bytes();
    let mut prk = [0u8; 32];
    prk.copy_from_slice(&result);
    Some(prk)
}

fn hkdf_expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) -> Option<()> {
    let mut prev = [0u8; 32];
    let mut prev_len = 0usize;
    let mut offset = 0usize;
    let mut counter = 1u8;
    while offset < out.len() {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(prk).ok()?;
        if prev_len > 0 {
            mac.update(&prev[..prev_len]);
        }
        mac.update(info);
        mac.update(&[counter]);
        let block = mac.finalize().into_bytes();
        let take = (out.len() - offset).min(32);
        out[offset..offset + take].copy_from_slice(&block[..take]);
        prev.copy_from_slice(&block);
        prev_len = 32;
        offset += take;
        counter = counter.wrapping_add(1);
    }
    prev.zeroize();
    Some(())
}

struct ReplayWindow {
    initialized: bool,
    max_seq: u64,
    bitmap: u64,
}

impl ReplayWindow {
    fn new() -> Self {
        Self {
            initialized: false,
            max_seq: 0,
            bitmap: 0,
        }
    }

    fn check_and_accept(&mut self, counter: u64) -> bool {
        if counter == 0 {
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            self.max_seq = counter;
            self.bitmap = 1;
            return true;
        }
        if counter > self.max_seq {
            let shift = counter - self.max_seq;
            if shift >= 64 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.max_seq = counter;
            return true;
        }
        let diff = self.max_seq - counter;
        if diff >= 64 {
            return false;
        }
        let mask = 1u64 << diff;
        if (self.bitmap & mask) != 0 {
            return false;
        }
        self.bitmap |= mask;
        true
    }
}

fn compute_header_mask(hdr_key: &[u8; 32], counter_le: &[u8]) -> Option<[u8; 10]> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(hdr_key).ok()?;
    mac.update(counter_le);
    let digest = mac.finalize().into_bytes();
    let mut mask = [0u8; 10];
    mask.copy_from_slice(&digest[..10]);
    Some(mask)
}

pub struct UdpCryptoSession {
    session_id: [u8; 8],
    tx_hdr_key: [u8; 32],
    rx_hdr_key: [u8; 32],
    tx_cipher: Aes256Gcm,
    rx_cipher: Aes256Gcm,
    tx_dir: u8,
    rx_dir: u8,
    tx_counter: AtomicU64,
    replay: Mutex<ReplayWindow>,
}

impl Drop for UdpCryptoSession {
    fn drop(&mut self) {
        self.tx_hdr_key.zeroize();
        self.rx_hdr_key.zeroize();
    }
}

impl UdpCryptoSession {
    pub fn derive(
        local_secret: &SecretKey,
        local_pub: &[u8; 33],
        local_nonce: &[u8; 16],
        remote_pub_sec1: &[u8; 33],
        remote_nonce: &[u8; 16],
    ) -> Option<Self> {
        if local_pub == remote_pub_sec1 {
            return None;
        }
        let remote_pub = PublicKey::from_sec1_bytes(remote_pub_sec1).ok()?;
        let shared = diffie_hellman(local_secret.to_nonzero_scalar(), remote_pub.as_affine());
        let mut ikm = [0u8; 32];
        ikm.copy_from_slice(shared.raw_secret_bytes().as_slice());

        let local_is_low = local_pub < remote_pub_sec1;
        let (pub_low, pub_high, nonce_low, nonce_high) = if local_is_low {
            (local_pub, remote_pub_sec1, local_nonce, remote_nonce)
        } else {
            (remote_pub_sec1, local_pub, remote_nonce, local_nonce)
        };
        let mut info = [0u8; 33 + 33 + 16 + 16];
        info[..33].copy_from_slice(pub_low);
        info[33..66].copy_from_slice(pub_high);
        info[66..82].copy_from_slice(nonce_low);
        info[82..98].copy_from_slice(nonce_high);

        let mut prk = hkdf_extract(b"zabor-ull-udp-v1", &ikm)?;
        ikm.zeroize();
        let mut okm = [0u8; 136];
        hkdf_expand(&prk, &info, &mut okm)?;
        prk.zeroize();

        let key_l2h = &okm[0..32];
        let key_h2l = &okm[32..64];
        let mut session_id = [0u8; 8];
        session_id.copy_from_slice(&okm[64..72]);
        let mut hdr_l2h = [0u8; 32];
        hdr_l2h.copy_from_slice(&okm[72..104]);
        let mut hdr_h2l = [0u8; 32];
        hdr_h2l.copy_from_slice(&okm[104..136]);

        let (tx_key, rx_key, tx_hdr_key, rx_hdr_key, tx_dir, rx_dir) = if local_is_low {
            (key_l2h, key_h2l, hdr_l2h, hdr_h2l, 0u8, 1u8)
        } else {
            (key_h2l, key_l2h, hdr_h2l, hdr_l2h, 1u8, 0u8)
        };
        hdr_l2h.zeroize();
        hdr_h2l.zeroize();
        let tx_cipher = Aes256Gcm::new_from_slice(tx_key).ok()?;
        let rx_cipher = Aes256Gcm::new_from_slice(rx_key).ok()?;
        okm.zeroize();

        Some(Self {
            session_id,
            tx_hdr_key,
            rx_hdr_key,
            tx_cipher,
            rx_cipher,
            tx_dir,
            rx_dir,
            tx_counter: AtomicU64::new(1),
            replay: Mutex::new(ReplayWindow::new()),
        })
    }

    pub fn unmask_header(&self, packet: &[u8]) -> Option<(u8, u64)> {
        if packet.len() < UDP_HEADER_LEN + UDP_TAG_LEN {
            return None;
        }
        let counter_le = &packet[10..18];
        let counter = u64::from_le_bytes([
            counter_le[0], counter_le[1], counter_le[2], counter_le[3], counter_le[4],
            counter_le[5], counter_le[6], counter_le[7],
        ]);
        if counter == 0 {
            return None;
        }
        let mask = compute_header_mask(&self.rx_hdr_key, counter_le)?;
        if (packet[0] ^ mask[0]) != UDP_MAGIC {
            return None;
        }
        for i in 0..8 {
            if (packet[2 + i] ^ mask[2 + i]) != self.session_id[i] {
                return None;
            }
        }
        Some((packet[1] ^ mask[1], counter))
    }

    pub fn encrypt_into(&self, kind: u8, plaintext: &[u8], out: &mut [u8]) -> Option<usize> {
        let total = UDP_HEADER_LEN + plaintext.len() + UDP_TAG_LEN;
        if total > out.len() {
            return None;
        }
        let counter = self.tx_counter.fetch_add(1, Ordering::Relaxed);
        if counter == 0 || counter >= MAX_TX_COUNTER {
            return None;
        }
        let counter_le = counter.to_le_bytes();
        let mask = compute_header_mask(&self.tx_hdr_key, &counter_le)?;
        out[0] = UDP_MAGIC ^ mask[0];
        out[1] = kind ^ mask[1];
        for i in 0..8 {
            out[2 + i] = self.session_id[i] ^ mask[2 + i];
        }
        out[10..18].copy_from_slice(&counter_le);
        out[UDP_HEADER_LEN..UDP_HEADER_LEN + plaintext.len()].copy_from_slice(plaintext);

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0] = self.tx_dir;
        nonce_bytes[4..12].copy_from_slice(&counter_le);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let (header, body) = out[..total].split_at_mut(UDP_HEADER_LEN);
        let (cipher_buf, tag_buf) = body.split_at_mut(plaintext.len());
        let tag = self
            .tx_cipher
            .encrypt_in_place_detached(nonce, header, cipher_buf)
            .ok()?;
        tag_buf.copy_from_slice(tag.as_slice());
        Some(total)
    }

    pub fn decrypt_in_place<'a>(&self, packet: &'a mut [u8]) -> Option<(u8, &'a [u8])> {
        let (kind, counter) = self.unmask_header(packet)?;
        self.decrypt_with_header(packet, kind, counter)
    }

    fn decrypt_with_header<'a>(
        &self,
        packet: &'a mut [u8],
        kind: u8,
        counter: u64,
    ) -> Option<(u8, &'a [u8])> {
        {
            let replay = self.replay.lock().ok()?;
            if replay.initialized && counter <= replay.max_seq {
                let diff = replay.max_seq - counter;
                if diff >= 64 || (replay.bitmap & (1u64 << diff)) != 0 {
                    return None;
                }
            }
        }
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0] = self.rx_dir;
        nonce_bytes[4..12].copy_from_slice(&counter.to_le_bytes());
        let nonce = Nonce::from_slice(&nonce_bytes);
        let body_len = packet.len() - UDP_HEADER_LEN - UDP_TAG_LEN;
        let (header, rest) = packet.split_at_mut(UDP_HEADER_LEN);
        let (cipher_buf, tag_buf) = rest.split_at_mut(body_len);
        let tag = Tag::<Aes256Gcm>::from_slice(tag_buf);
        self.rx_cipher
            .decrypt_in_place_detached(nonce, header, cipher_buf, tag)
            .ok()?;
        let mut replay = self.replay.lock().ok()?;
        if !replay.check_and_accept(counter) {
            return None;
        }
        Some((kind, cipher_buf))
    }
}

fn discover_host_addr(bound_port: u16, stun_urls: &[String]) -> Option<SocketAddr> {
    if bound_port == 0 {
        return None;
    }
    let probe = UdpSocket::bind("0.0.0.0:0").ok()?;
    let mut connected = false;
    for url in stun_urls {
        let Some((host, port)) = parse_stun_host_port(url) else {
            continue;
        };
        let Ok(addrs) = (host.as_str(), port).to_socket_addrs() else {
            continue;
        };
        if let Some(server) = addrs.into_iter().find(|a| a.is_ipv4()) {
            if probe.connect(server).is_ok() {
                connected = true;
                break;
            }
        }
    }
    if !connected && probe.connect("192.0.2.1:1").is_err() {
        return None;
    }
    match probe.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => {
            Some(SocketAddr::V4(SocketAddrV4::new(ip, bound_port)))
        }
        _ => None,
    }
}

fn parse_stun_host_port(url: &str) -> Option<(String, u16)> {
    let rest = url.strip_prefix("stun:")?;
    let host_port = rest.split('?').next()?;
    if host_port.starts_with('[') {
        return None;
    }
    if let Some((host, port_str)) = host_port.rsplit_once(':') {
        let port = port_str.parse::<u16>().ok()?;
        (!host.is_empty() && port > 0).then(|| (host.to_owned(), port))
    } else {
        (!host_port.is_empty()).then(|| (host_port.to_owned(), 3478))
    }
}

fn parse_stun_binding_response(packet: &[u8], expected_txn: &[u8; 12]) -> Option<SocketAddr> {
    if packet.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([packet[0], packet[1]]);
    let msg_len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    let cookie = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    if msg_type != 0x0101 || cookie != STUN_MAGIC_COOKIE || packet[8..20] != *expected_txn {
        return None;
    }
    let end = (20 + msg_len).min(packet.len());
    let mut pos = 20;
    let mut mapped_fallback: Option<SocketAddr> = None;
    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let attr_len = usize::from(u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]));
        pos += 4;
        if pos + attr_len > end {
            break;
        }
        let val = &packet[pos..pos + attr_len];
        if attr_type == 0x0020 && attr_len >= 8 && val[1] == 0x01 {
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            let cookie_bytes = STUN_MAGIC_COOKIE.to_be_bytes();
            let ip = Ipv4Addr::new(
                val[4] ^ cookie_bytes[0],
                val[5] ^ cookie_bytes[1],
                val[6] ^ cookie_bytes[2],
                val[7] ^ cookie_bytes[3],
            );
            if xport > 0 && !ip.is_unspecified() {
                return Some(SocketAddr::V4(SocketAddrV4::new(ip, xport)));
            }
        } else if attr_type == 0x0001 && attr_len >= 8 && val[1] == 0x01 {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            if port > 0 && !ip.is_unspecified() {
                mapped_fallback = Some(SocketAddr::V4(SocketAddrV4::new(ip, port)));
            }
        }
        pos += (attr_len + 3) & !3;
    }
    mapped_fallback
}

fn discover_srflx(socket: &UdpSocket, stun_urls: &[String]) -> Option<SocketAddr> {
    let mut probed = 0usize;
    for url in stun_urls {
        if probed >= 2 {
            break;
        }
        let Some((host, port)) = parse_stun_host_port(url) else {
            continue;
        };
        let Ok(addrs) = (host.as_str(), port).to_socket_addrs() else {
            continue;
        };
        let Some(server) = addrs.into_iter().find(|a| a.is_ipv4()) else {
            continue;
        };
        probed += 1;
        let mut req = [0u8; 20];
        req[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
        req[2..4].copy_from_slice(&0u16.to_be_bytes());
        req[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        let mut txn = [0u8; 12];
        if getrandom::fill(&mut txn).is_err() {
            return None;
        }
        req[8..20].copy_from_slice(&txn);
        if socket.send_to(&req, server).is_err() {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(200);
        let mut buf = [0u8; 512];
        while Instant::now() < deadline {
            let rem = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .max(1) as i32;
            if !wait_readable(socket, rem) {
                break;
            }
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                if from == server {
                    if let Some(mapped) = parse_stun_binding_response(&buf[..n], &txn) {
                        return Some(mapped);
                    }
                }
            }
        }
    }
    None
}

fn wait_readable(socket: &UdpSocket, timeout_ms: i32) -> bool {
    #[cfg(windows)]
    {
        zabor_desktop_platform::udp::wait_udp_readable(socket, timeout_ms)
    }
    #[cfg(not(windows))]
    {
        let _ = socket;
        std::thread::sleep(Duration::from_millis(timeout_ms.clamp(1, 5) as u64));
        true
    }
}

fn set_dscp(socket: &UdpSocket) {
    #[cfg(windows)]
    {
        match std::env::var("ZABOR_UDP_DSCP")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("af41" | "vi" | "0x88") => {
                let _ = zabor_desktop_platform::udp::set_udp_dscp_tos(socket, 0x88);
            }
            Some("cs4" | "0x80") => {
                let _ = zabor_desktop_platform::udp::set_udp_dscp_tos(socket, 0x80);
            }
            Some("be" | "none" | "0" | "0x00") => {}
            _ => {
                let _ = zabor_desktop_platform::udp::set_udp_dscp_ef(socket);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = socket;
    }
}

fn encode_ping(ping_id: u32, tx_us: u64) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&ping_id.to_le_bytes());
    out[4..12].copy_from_slice(&tx_us.to_le_bytes());
    out
}

fn decode_ping(bytes: &[u8]) -> Option<(u32, u64)> {
    if bytes.len() < 12 {
        return None;
    }
    let ping_id = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let tx_us = u64::from_le_bytes([
        bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11],
    ]);
    Some((ping_id, tx_us))
}

pub struct DirectUdpTransport {
    socket: Arc<UdpSocket>,
    peer: String,
    identity: Option<Arc<DirectUdpIdentity>>,
    loopback_only: bool,
    local_nonce: [u8; 16],
    local_pub_bytes: [u8; 33],
    local_secret: Mutex<Option<SecretKey>>,
    local_candidates: Mutex<Vec<(u8, SocketAddr)>>,
    remote_candidates: Mutex<Vec<(u8, SocketAddr)>>,
    crypto: RwLock<Option<Arc<UdpCryptoSession>>>,
    active_remote: RwLock<Option<(u8, SocketAddr)>>,
    best_rtt_us: AtomicU32,
    last_rx_ms: AtomicU64,
    ready: AtomicBool,
    candidates_ready: AtomicBool,
    fast_probe_reset: AtomicBool,
    active_route_kind: AtomicU8,
    started_at: Instant,
    stop: Arc<AtomicBool>,
    rx_thread: Mutex<Option<JoinHandle<()>>>,
}

pub struct DirectUdpContext {
    pub peer: String,
    pub identity: Option<Arc<DirectUdpIdentity>>,
    pub lifetime: PeerLifetime,
    pub started_at: Instant,
    pub controls: Option<Arc<AudioControls>>,
    pub mixer: Arc<Mutex<Option<Arc<AudioMixer>>>>,
    pub rx_lane: Arc<Mutex<Option<Arc<UllRxHandle>>>>,
    pub peer_confirmed_ull: Arc<AtomicBool>,
    pub peer_supports_adpcm: Arc<AtomicBool>,
    pub peer_rx_loss_pct: Arc<AtomicU8>,
    pub local_rx_loss_pct: Arc<AtomicU8>,
    pub stun_urls: Vec<String>,
    pub on_local_setup: Option<Arc<dyn Fn(Vec<u8>) + Send + Sync>>,
}

impl DirectUdpTransport {
    pub fn spawn(ctx: DirectUdpContext) -> Option<Arc<Self>> {
        Self::spawn_inner(ctx, "0.0.0.0:0", false)
    }

    #[cfg(test)]
    fn spawn_loopback(ctx: DirectUdpContext) -> Option<Arc<Self>> {
        Self::spawn_inner(ctx, "127.0.0.1:0", true)
    }

    fn spawn_inner(ctx: DirectUdpContext, bind_addr: &str, loopback_only: bool) -> Option<Arc<Self>> {
        let socket = UdpSocket::bind(bind_addr).ok()?;
        let bound_addr = socket.local_addr().ok()?;
        socket.set_nonblocking(true).ok()?;
        set_dscp(&socket);
        let secret = SecretKey::random(&mut OsRng);
        let pub_encoded = secret.public_key().to_encoded_point(true);
        let mut local_pub_bytes = [0u8; 33];
        if pub_encoded.as_bytes().len() != 33 {
            return None;
        }
        local_pub_bytes.copy_from_slice(pub_encoded.as_bytes());
        let mut local_nonce = [0u8; 16];
        getrandom::fill(&mut local_nonce).ok()?;

        let initial_cands = if loopback_only {
            vec![(UDP_CAND_HOST, bound_addr)]
        } else {
            Vec::new()
        };

        let transport = Arc::new(Self {
            socket: Arc::new(socket),
            peer: ctx.peer.clone(),
            identity: ctx.identity.clone(),
            loopback_only,
            local_nonce,
            local_pub_bytes,
            local_secret: Mutex::new(Some(secret)),
            local_candidates: Mutex::new(initial_cands),
            remote_candidates: Mutex::new(Vec::new()),
            crypto: RwLock::new(None),
            active_remote: RwLock::new(None),
            best_rtt_us: AtomicU32::new(0),
            last_rx_ms: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            candidates_ready: AtomicBool::new(loopback_only),
            fast_probe_reset: AtomicBool::new(false),
            active_route_kind: AtomicU8::new(ROUTE_NONE),
            started_at: ctx.started_at,
            stop: Arc::new(AtomicBool::new(false)),
            rx_thread: Mutex::new(None),
        });

        let t = transport.clone();
        let handle = std::thread::Builder::new()
            .name("zabor-ull-udp-rx".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                #[cfg(windows)]
                let _mmcss = zabor_desktop_platform::mmcss::MmcssGuard::pro_audio();
                if !loopback_only {
                    let mut cands = Vec::with_capacity(2);
                    if let Some(host) = discover_host_addr(bound_addr.port(), &ctx.stun_urls) {
                        cands.push((UDP_CAND_HOST, host));
                    }
                    if let Some(srflx) = discover_srflx(&t.socket, &ctx.stun_urls) {
                        if !cands.iter().any(|(_, a)| *a == srflx) {
                            cands.push((UDP_CAND_SRFLX, srflx));
                        }
                    }
                    if let Ok(mut guard) = t.local_candidates.lock() {
                        *guard = cands;
                    }
                    t.candidates_ready.store(true, Ordering::Release);
                }
                if let Some(cb) = &ctx.on_local_setup {
                    cb(t.build_local_setup());
                }
                let mut rx_buf = [0u8; UDP_MAX_PACKET];
                let mut tx_buf = [0u8; UDP_MAX_PACKET];
                let mut last_probe_at = Instant::now() - Duration::from_secs(5);
                let mut ping_id = 1u32;
                let mut sent_pings: [Option<(u32, u64)>; SENT_PING_RING_LEN] = [None; SENT_PING_RING_LEN];
                let mut sent_ping_idx = 0usize;
                let mut crypto_ready_at: Option<Instant> = None;

                while !t.stop.load(Ordering::Acquire) && ctx.lifetime.is_alive() {
                    if t.fast_probe_reset.swap(false, Ordering::AcqRel) {
                        crypto_ready_at = Some(Instant::now());
                        last_probe_at = Instant::now() - Duration::from_secs(5);
                    }
                    let has_crypto = t.crypto.read().ok().is_some_and(|g| g.is_some());
                    if has_crypto {
                        let ready_since = *crypto_ready_at.get_or_insert_with(Instant::now);
                        let now = Instant::now();
                        let now_ms = t.started_at.elapsed().as_millis() as u64;
                        let last_rx = t.last_rx_ms.load(Ordering::Acquire);
                        let healthy = t.ready.load(Ordering::Acquire)
                            && now_ms.saturating_sub(last_rx) <= UDP_HEALTH_TIMEOUT_MS;
                        if t.ready.load(Ordering::Acquire) && !healthy {
                            t.ready.store(false, Ordering::Release);
                            t.best_rtt_us.store(0, Ordering::Release);
                        }
                        let interval_ms = if healthy {
                            UDP_PROBE_KEEPALIVE_MS
                        } else if ready_since.elapsed().as_millis() as u64
                            <= UDP_PROBE_FAST_WINDOW_MS
                        {
                            UDP_PROBE_FAST_MS
                        } else {
                            UDP_PROBE_RETRY_MS
                        };
                        if now.saturating_duration_since(last_probe_at).as_millis() as u64
                            >= interval_ms
                        {
                            last_probe_at = now;
                            let session = t.crypto.read().ok().and_then(|g| g.clone());
                            if let Some(session) = session {
                                let cands: Vec<SocketAddr> = t
                                    .remote_candidates
                                    .lock()
                                    .map(|g| g.iter().map(|(_, a)| *a).collect())
                                    .unwrap_or_default();
                                let active = t
                                    .active_remote
                                    .read()
                                    .ok()
                                    .and_then(|g| g.map(|(_, a)| a));
                                let tx_us = t.started_at.elapsed().as_micros() as u64;
                                let current_ping_id = ping_id;
                                let payload = encode_ping(current_ping_id, tx_us);
                                ping_id = ping_id.wrapping_add(1);
                                let mut sent_any = false;
                                if healthy {
                                    if let Some(addr) = active {
                                        if let Some(len) =
                                            session.encrypt_into(UDP_TYPE_PING, &payload, &mut tx_buf)
                                        {
                                            if t.socket.send_to(&tx_buf[..len], addr).is_ok() {
                                                sent_any = true;
                                            }
                                        }
                                    }
                                } else {
                                    for addr in cands {
                                        if let Some(len) =
                                            session.encrypt_into(UDP_TYPE_PING, &payload, &mut tx_buf)
                                        {
                                            if t.socket.send_to(&tx_buf[..len], addr).is_ok() {
                                                sent_any = true;
                                            }
                                        }
                                    }
                                }
                                if sent_any {
                                    sent_pings[sent_ping_idx] = Some((current_ping_id, tx_us));
                                    sent_ping_idx = (sent_ping_idx + 1) % SENT_PING_RING_LEN;
                                }
                            }
                        }
                    }

                    if !wait_readable(&t.socket, 20) {
                        continue;
                    }
                    let mut rx_polled = 0usize;
                    let mut gcm_fails = 0u32;
                    while rx_polled < MAX_RX_PER_POLL
                        && !t.stop.load(Ordering::Acquire)
                        && ctx.lifetime.is_alive()
                    {
                        let Ok((n, src)) = t.socket.recv_from(&mut rx_buf) else {
                            break;
                        };
                        rx_polled += 1;
                        if n < UDP_HEADER_LEN + UDP_TAG_LEN {
                            continue;
                        }
                        let session = t.crypto.read().ok().and_then(|g| g.clone());
                        let Some(session) = session else {
                            continue;
                        };
                        let Some((kind_pre, counter_pre)) = session.unmask_header(&rx_buf[..n]) else {
                            continue;
                        };
                        let Some((kind, payload)) =
                            session.decrypt_with_header(&mut rx_buf[..n], kind_pre, counter_pre)
                        else {
                            gcm_fails = gcm_fails.saturating_add(1);
                            if gcm_fails >= MAX_GCM_FAILS_PER_POLL {
                                std::thread::sleep(Duration::from_millis(2));
                                break;
                            }
                            continue;
                        };
                        gcm_fails = 0;
                        let now_ms = t.started_at.elapsed().as_millis() as u64;
                        t.last_rx_ms.store(now_ms, Ordering::Release);
                        match kind {
                            UDP_TYPE_VOICE => {
                                let Some(header) = UltraVoiceHeader::decode(payload) else {
                                    continue;
                                };
                                if header.cap_adpcm || header.codec == UllCodec::Adpcm {
                                    ctx.peer_supports_adpcm.store(true, Ordering::Release);
                                }
                                ctx.peer_confirmed_ull.store(true, Ordering::Release);
                                if header.dtx_silence {
                                    if header.capture_epoch != 0 {
                                        if let Ok(guard) = ctx.rx_lane.try_lock() {
                                            if let Some(handle) = guard.as_ref().filter(|h| h.is_active()) {
                                                handle.push_dtx(header);
                                            }
                                        }
                                    }
                                    continue;
                                }
                                let voice_body = &payload[ULTRA_VOICE_HEADER_LEN..];
                                if voice_body.is_empty() || voice_body.len() > 512 {
                                    continue;
                                }
                                let active_mixer = ctx.mixer.lock().ok().and_then(|g| g.clone());
                                let Some(mixer) = active_mixer else {
                                    continue;
                                };
                                let handle_opt = {
                                    let Ok(mut guard) = ctx.rx_lane.try_lock() else {
                                        continue;
                                    };
                                    if guard.as_ref().is_none_or(|h| !h.is_active()) {
                                        *guard = mixer.add_ull_rx_lane(
                                            format!("ull:{}", ctx.peer),
                                            &ctx.peer,
                                            ctx.lifetime.clone(),
                                            ctx.peer_rx_loss_pct.clone(),
                                            ctx.local_rx_loss_pct.clone(),
                                        );
                                    }
                                    guard.clone()
                                };
                                if let Some(handle) = handle_opt {
                                    let arrival_us = t.started_at.elapsed().as_micros() as u64;
                                    handle.push_packet(header, voice_body, arrival_us);
                                }
                            }
                            UDP_TYPE_PING => {
                                if is_allowed_candidate_addr(src, loopback_only) {
                                    if let Ok(mut cands) = t.remote_candidates.lock() {
                                        if !cands.iter().any(|(_, a)| *a == src)
                                            && cands.len() < MAX_CANDIDATES + 2
                                        {
                                            cands.push((UDP_CAND_PRFLX, src));
                                        }
                                    }
                                    if let Some((id, echo_tx_us)) = decode_ping(payload) {
                                        let pong = encode_ping(id, echo_tx_us);
                                        if let Some(len) =
                                            session.encrypt_into(UDP_TYPE_PONG, &pong, &mut tx_buf)
                                        {
                                            let _ = t.socket.send_to(&tx_buf[..len], src);
                                        }
                                    }
                                }
                            }
                            UDP_TYPE_PONG => {
                                let Some((pong_id, echo_tx_us)) = decode_ping(payload) else {
                                    continue;
                                };
                                let matched_tx_us = sent_pings.iter_mut().find_map(|slot| {
                                    match *slot {
                                        Some((id, tx_us)) if id == pong_id && tx_us == echo_tx_us => {
                                            *slot = None;
                                            Some(tx_us)
                                        }
                                        _ => None,
                                    }
                                });
                                let Some(sent_tx_us) = matched_tx_us else {
                                    continue;
                                };
                                let now_us = t.started_at.elapsed().as_micros() as u64;
                                let rtt_us = now_us
                                    .saturating_sub(sent_tx_us)
                                    .clamp(1, 10_000_000) as u32;
                                let route = classify_ipv4_route(src);
                                let prev_best = t.best_rtt_us.load(Ordering::Acquire);
                                let should_switch = prev_best == 0
                                    || !t.ready.load(Ordering::Acquire)
                                    || rtt_us + 2_000 < prev_best
                                    || t.active_remote
                                        .read()
                                        .ok()
                                        .is_some_and(|g| g.is_some_and(|(_, a)| a == src));
                                if should_switch {
                                    t.best_rtt_us.store(rtt_us, Ordering::Release);
                                    t.active_route_kind.store(route, Ordering::Release);
                                    if let Ok(mut active) = t.active_remote.write() {
                                        *active = Some((route, src));
                                    }
                                }
                                t.ready.store(true, Ordering::Release);
                                if let Some(controls) = &ctx.controls {
                                    update_rtt_metrics(controls, rtt_us, route, true);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            })
            .ok()?;
        if let Ok(mut slot) = transport.rx_thread.lock() {
            *slot = Some(handle);
        }
        Some(transport)
    }

    pub fn build_local_setup(&self) -> Vec<u8> {
        let cands = self
            .local_candidates
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if let Some(identity) = &self.identity {
            encode_udp_setup_signed(
                identity,
                &self.peer,
                &self.local_nonce,
                &self.local_pub_bytes,
                &cands,
            )
        } else {
            encode_udp_setup(&self.local_nonce, &self.local_pub_bytes, &cands)
        }
    }

    pub fn on_remote_setup(&self, bytes: &[u8]) -> bool {
        let Some((setup, unsigned_body, sig)) = decode_udp_setup_inner(bytes, self.loopback_only)
        else {
            return false;
        };
        if let Some(identity) = &self.identity {
            if identity.verify_peer_setup(&self.peer, unsigned_body, sig)
                == SetupAuthResult::RejectedPinned
            {
                return false;
            }
        }
        let mut added_candidate = false;
        if let Ok(mut cands) = self.remote_candidates.lock() {
            for (kind, addr) in setup.candidates {
                if !cands.iter().any(|(_, a)| *a == addr) && cands.len() < MAX_CANDIDATES + 2 {
                    cands.push((kind, addr));
                    added_candidate = true;
                }
            }
        }
        let mut derived_crypto = false;
        let need_crypto = self.crypto.read().ok().is_some_and(|g| g.is_none());
        if need_crypto {
            let derived = self.local_secret.lock().ok().and_then(|mut guard| {
                let secret = guard.as_ref()?;
                let session = UdpCryptoSession::derive(
                    secret,
                    &self.local_pub_bytes,
                    &self.local_nonce,
                    &setup.pubkey_sec1,
                    &setup.nonce,
                )?;
                let _ = guard.take();
                Some(session)
            });
            if let Some(session) = derived {
                if let Ok(mut guard) = self.crypto.write() {
                    if guard.is_none() {
                        *guard = Some(Arc::new(session));
                        derived_crypto = true;
                    }
                }
            }
        }
        if added_candidate || derived_crypto {
            self.fast_probe_reset.store(true, Ordering::Release);
        }
        added_candidate || derived_crypto
    }

    pub fn needs_setup_resend(&self) -> bool {
        self.candidates_ready.load(Ordering::Acquire) && !self.is_healthy()
    }

    pub fn is_healthy(&self) -> bool {
        if !self.ready.load(Ordering::Acquire) {
            return false;
        }
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        let last_rx = self.last_rx_ms.load(Ordering::Acquire);
        now_ms.saturating_sub(last_rx) <= UDP_HEALTH_TIMEOUT_MS
    }

    pub fn try_send_voice(&self, raw_voice_packet: &[u8]) -> Option<u8> {
        if !self.is_healthy() {
            return None;
        }
        let crypto_guard = self.crypto.try_read().ok()?;
        let session = crypto_guard.as_ref()?;
        let remote_guard = self.active_remote.try_read().ok()?;
        let (route_kind, addr) = (*remote_guard)?;
        let mut out = [0u8; UDP_MAX_PACKET];
        let len = session.encrypt_into(UDP_TYPE_VOICE, raw_voice_packet, &mut out)?;
        match self.socket.send_to(&out[..len], addr) {
            Ok(written) if written == len => Some(route_kind),
            _ => None,
        }
    }

    pub fn active_route_kind(&self) -> u8 {
        if self.is_healthy() {
            self.active_route_kind.load(Ordering::Acquire)
        } else {
            ROUTE_NONE
        }
    }
}

impl Drop for DirectUdpTransport {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut slot) = self.rx_thread.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_settings::AudioSettings;
    use zabor_dsp::jitter::{FrameCadence, ULTRA_VOICE_VERSION};

    #[test]
    fn udp_setup_signature_blocks_mitm_and_downgrade_for_pinned_peer() {
        let alice_chat = ChatIdentity::generate();
        let bob_chat = ChatIdentity::generate();
        let mallory_chat = ChatIdentity::generate();
        let alice_id = Arc::new(DirectUdpIdentity::from_chat_identity("alice".into(), &alice_chat).unwrap());
        let bob_id = Arc::new(DirectUdpIdentity::from_chat_identity("bob".into(), &bob_chat).unwrap());
        let mallory_id =
            Arc::new(DirectUdpIdentity::from_chat_identity("bob".into(), &mallory_chat).unwrap());
        let bob_jwk = bob_chat.public_key().unwrap().to_string();
        assert!(alice_id.set_peer_jwk("bob", &bob_jwk));

        let nonce = [9u8; 16];
        let pubkey = [3u8; 33];
        let cands = vec![(UDP_CAND_HOST, "192.168.1.42:45000".parse().unwrap())];
        let valid_signed = encode_udp_setup_signed(&bob_id, "alice", &nonce, &pubkey, &cands);
        let (_, body, sig) = decode_udp_setup_inner(&valid_signed, false).unwrap();
        assert_eq!(
            alice_id.verify_peer_setup("bob", body, sig),
            SetupAuthResult::VerifiedPinned
        );

        let mut tampered_cand = valid_signed.clone();
        tampered_cand[SETUP_MIN_LEN + 4] ^= 0x01;
        let (_, tb, ts) = decode_udp_setup_inner(&tampered_cand, false).unwrap();
        assert_eq!(
            alice_id.verify_peer_setup("bob", tb, ts),
            SetupAuthResult::RejectedPinned
        );

        let mut tampered_key = valid_signed.clone();
        tampered_key[20] ^= 0x01;
        let (_, kb, ks) = decode_udp_setup_inner(&tampered_key, false).unwrap();
        assert_eq!(
            alice_id.verify_peer_setup("bob", kb, ks),
            SetupAuthResult::RejectedPinned
        );

        let unsigned = encode_udp_setup(&nonce, &pubkey, &cands);
        let (_, ub, us) = decode_udp_setup_inner(&unsigned, false).unwrap();
        assert_eq!(
            alice_id.verify_peer_setup("bob", ub, us),
            SetupAuthResult::RejectedPinned
        );

        let reflected = encode_udp_setup_signed(&alice_id, "bob", &nonce, &pubkey, &cands);
        let (_, rb, rs) = decode_udp_setup_inner(&reflected, false).unwrap();
        assert_eq!(
            alice_id.verify_peer_setup("bob", rb, rs),
            SetupAuthResult::RejectedPinned
        );

        let wrong_key = encode_udp_setup_signed(&mallory_id, "alice", &nonce, &pubkey, &cands);
        let (_, mb, ms) = decode_udp_setup_inner(&wrong_key, false).unwrap();
        assert_eq!(
            alice_id.verify_peer_setup("bob", mb, ms),
            SetupAuthResult::RejectedPinned
        );

        assert_eq!(
            alice_id.verify_peer_setup("charlie", ub, us),
            SetupAuthResult::Unpinned
        );
    }

    #[test]
    fn udp_setup_filters_disallowed_ipv4_candidates() {
        let nonce = [7u8; 16];
        let pubkey = [2u8; 33];
        let cands = vec![
            (UDP_CAND_HOST, "127.0.0.1:41000".parse().unwrap()),
            (UDP_CAND_HOST, "224.0.0.1:41000".parse().unwrap()),
            (UDP_CAND_HOST, "255.255.255.255:41000".parse().unwrap()),
            (UDP_CAND_HOST, "169.254.169.254:41000".parse().unwrap()),
        ];
        let encoded = encode_udp_setup(&nonce, &pubkey, &cands);
        let prod_decoded = decode_udp_setup(&encoded).unwrap();
        assert!(prod_decoded.candidates.is_empty());

        let (loopback_decoded, _, _) = decode_udp_setup_inner(&encoded, true).unwrap();
        assert_eq!(loopback_decoded.candidates.len(), 1);
        assert_eq!(
            loopback_decoded.candidates[0].1,
            "127.0.0.1:41000".parse().unwrap()
        );
    }

    #[test]
    fn udp_setup_round_trip_and_rejects_malformed() {
        let nonce = [7u8; 16];
        let pubkey = [2u8; 33];
        let cands = vec![
            (UDP_CAND_HOST, "192.168.1.10:41000".parse().unwrap()),
            (UDP_CAND_SRFLX, "203.0.113.5:52000".parse().unwrap()),
        ];
        let encoded = encode_udp_setup(&nonce, &pubkey, &cands);
        let decoded = decode_udp_setup(&encoded).unwrap();
        assert_eq!(decoded.nonce, nonce);
        assert_eq!(decoded.pubkey_sec1, pubkey);
        assert_eq!(decoded.candidates, cands);
        assert!(decode_udp_setup(&encoded[..10]).is_none());
    }

    #[test]
    fn stun_binding_response_decodes_xor_mapped_ipv4() {
        let txn = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let mut resp = vec![0u8; 32];
        resp[0..2].copy_from_slice(&0x0101u16.to_be_bytes());
        resp[2..4].copy_from_slice(&12u16.to_be_bytes());
        resp[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp[8..20].copy_from_slice(&txn);
        resp[20..22].copy_from_slice(&0x0020u16.to_be_bytes());
        resp[22..24].copy_from_slice(&8u16.to_be_bytes());
        resp[25] = 0x01;
        let xport = 32853u16 ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        resp[26..28].copy_from_slice(&xport.to_be_bytes());
        let ip = Ipv4Addr::new(192, 0, 2, 1).octets();
        let cookie = STUN_MAGIC_COOKIE.to_be_bytes();
        for i in 0..4 {
            resp[28 + i] = ip[i] ^ cookie[i];
        }
        let parsed = parse_stun_binding_response(&resp, &txn).unwrap();
        assert_eq!(parsed, "192.0.2.1:32853".parse().unwrap());
        assert!(parse_stun_binding_response(&resp, &[0u8; 12]).is_none());
    }

    #[test]
    fn replay_window_and_crypto_tamper_rejection() {
        let mut rw = ReplayWindow::new();
        assert!(!rw.check_and_accept(0));
        assert!(rw.check_and_accept(10));
        assert!(!rw.check_and_accept(10));
        assert!(rw.check_and_accept(5));
        assert!(rw.check_and_accept(80));
        assert!(!rw.check_and_accept(10));

        let sk_a = SecretKey::random(&mut OsRng);
        let sk_b = SecretKey::random(&mut OsRng);
        let mut pub_a = [0u8; 33];
        let mut pub_b = [0u8; 33];
        pub_a.copy_from_slice(sk_a.public_key().to_encoded_point(true).as_bytes());
        pub_b.copy_from_slice(sk_b.public_key().to_encoded_point(true).as_bytes());
        let n_a = [11u8; 16];
        let n_b = [22u8; 16];
        let a = UdpCryptoSession::derive(&sk_a, &pub_a, &n_a, &pub_b, &n_b).unwrap();
        let b = UdpCryptoSession::derive(&sk_b, &pub_b, &n_b, &pub_a, &n_a).unwrap();

        let mut pkt = [0u8; 128];
        let len = a.encrypt_into(UDP_TYPE_VOICE, b"hello-ull", &mut pkt).unwrap();
        assert!(pkt[0] != UDP_MAGIC || pkt[2..10] != a.session_id);
        let mut pkt2 = [0u8; 128];
        let len2 = a.encrypt_into(UDP_TYPE_VOICE, b"hello-ull", &mut pkt2).unwrap();
        assert_eq!(len, len2);
        assert_ne!(&pkt[..10], &pkt2[..10]);
        let mut tampered_hdr = pkt;
        tampered_hdr[3] ^= 0x01;
        assert!(b.unmask_header(&tampered_hdr[..len]).is_none());
        assert!(b.decrypt_in_place(&mut tampered_hdr[..len]).is_none());
        let mut tampered = pkt;
        tampered[len - 1] ^= 0x01;
        assert!(b.decrypt_in_place(&mut tampered[..len]).is_none());

        let (kind, body) = b.decrypt_in_place(&mut pkt[..len]).unwrap();
        assert_eq!(kind, UDP_TYPE_VOICE);
        assert_eq!(body, b"hello-ull");
        assert!(b.decrypt_in_place(&mut pkt[..len]).is_none());
    }

    #[test]
    fn direct_udp_loopback_punches_encrypts_and_measures_rtt() {
        let controls_a = Arc::new(AudioControls::new(AudioSettings::default()));
        let controls_b = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer_b_arc = Arc::new(AudioMixer::new(controls_b.clone()));
        let mixer_a = Arc::new(Mutex::new(Some(Arc::new(AudioMixer::new(controls_a.clone())))));
        let mixer_b = Arc::new(Mutex::new(Some(mixer_b_arc.clone())));
        let (mut eng_a, _ev_a) = crate::media::MediaEngine::new_data_only("a".into());
        let (mut eng_b, _ev_b) = crate::media::MediaEngine::new_data_only("b".into());
        eng_a.authorize_peers(vec!["b".into()]);
        eng_b.authorize_peers(vec!["a".into()]);
        let life_a = crate::media::PeerLifetime::new();
        let life_b = crate::media::PeerLifetime::new();
        let shared_start = Instant::now();
        let t_a = DirectUdpTransport::spawn_loopback(DirectUdpContext {
            peer: "b".into(),
            identity: None,
            lifetime: life_a,
            started_at: shared_start,
            controls: Some(controls_a.clone()),
            mixer: mixer_a,
            rx_lane: Arc::new(Mutex::new(None)),
            peer_confirmed_ull: Arc::new(AtomicBool::new(false)),
            peer_supports_adpcm: Arc::new(AtomicBool::new(false)),
            peer_rx_loss_pct: Arc::new(AtomicU8::new(0)),
            local_rx_loss_pct: Arc::new(AtomicU8::new(0)),
            stun_urls: Vec::new(),
            on_local_setup: None,
        })
        .unwrap();
        let t_b = DirectUdpTransport::spawn_loopback(DirectUdpContext {
            peer: "a".into(),
            identity: None,
            lifetime: life_b,
            started_at: shared_start,
            controls: Some(controls_b.clone()),
            mixer: mixer_b,
            rx_lane: Arc::new(Mutex::new(None)),
            peer_confirmed_ull: Arc::new(AtomicBool::new(false)),
            peer_supports_adpcm: Arc::new(AtomicBool::new(false)),
            peer_rx_loss_pct: Arc::new(AtomicU8::new(0)),
            local_rx_loss_pct: Arc::new(AtomicU8::new(0)),
            stun_urls: Vec::new(),
            on_local_setup: None,
        })
        .unwrap();

        let setup_a = t_a.build_local_setup();
        let setup_b = t_b.build_local_setup();
        assert!(t_a.on_remote_setup(&setup_b));
        assert!(t_b.on_remote_setup(&setup_a));

        assert!(t_a.local_secret.lock().unwrap().is_none());
        assert!(t_b.local_secret.lock().unwrap().is_none());
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline && (!t_a.is_healthy() || !t_b.is_healthy()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t_a.is_healthy());
        assert!(t_b.is_healthy());
        assert!(controls_a.diagnostics_ull_p2p_rtt_us.load(Ordering::Acquire) > 0);
        assert_eq!(
            controls_a.diagnostics_ull_route_kind.load(Ordering::Acquire),
            ROUTE_UDP_HOST
        );

        let hdr = UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2,
            dtx_silence: false,
            codec: UllCodec::Adpcm,
            has_redundant_prev: false,
            cap_adpcm: true,
            seq: 1,
            capture_epoch: 1,
            timestamp_samples: 0,
            rx_loss_pct: 0,
        };
        let mut voice_pkt = [0u8; ULTRA_VOICE_HEADER_LEN + 51];
        let mut raw_hdr = [0u8; ULTRA_VOICE_HEADER_LEN];
        hdr.encode(&mut raw_hdr);
        voice_pkt[..ULTRA_VOICE_HEADER_LEN].copy_from_slice(&raw_hdr);
        assert_eq!(t_a.try_send_voice(&voice_pkt), Some(ROUTE_UDP_HOST));
        let mut render_buf = [0.0_f32; 192];
        let deadline_rx = Instant::now() + Duration::from_millis(400);
        while Instant::now() < deadline_rx
            && controls_b.diagnostics_ull_rx_packets.load(Ordering::Acquire) == 0
        {
            mixer_b_arc.render_pcm(&mut render_buf);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(controls_b.diagnostics_ull_rx_packets.load(Ordering::Acquire) >= 1);
        let udp_rtt = controls_a.diagnostics_ull_p2p_rtt_us.load(Ordering::Acquire);
        update_rtt_metrics(&controls_a, 99_999, ROUTE_DC, false);
        assert_eq!(
            controls_a.diagnostics_ull_p2p_rtt_us.load(Ordering::Acquire),
            udp_rtt
        );
        assert_eq!(
            controls_a.diagnostics_ull_route_kind.load(Ordering::Acquire),
            ROUTE_UDP_HOST
        );
        let _ = t_b;
        let _ = t_a;
    }
}
