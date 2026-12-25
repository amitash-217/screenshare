//! SFU configuration: channels, members with tokens, limits. Read from a TOML file and reloaded live.
//! Bind and advertise addresses change only with a restart; members, channels and tokens reload.
use std::net::SocketAddr;
use std::path::Path;

use serde::Deserialize;
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub server: ServerCfg,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default, rename = "channel")]
    pub channels: Vec<ChannelCfg>,
    #[serde(default, rename = "member")]
    pub members: Vec<MemberCfg>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerCfg {
    /// UDP socket for media. Port 0 picks a free port (tests).
    pub bind: SocketAddr,
    /// The one address clients are told to send media to. Port 0 means "the bound port".
    pub advertise: SocketAddr,
    /// WebSocket signaling, plain `ws://`; a reverse proxy adds TLS.
    pub http: SocketAddr,
    /// Take the client IP from the last `X-Forwarded-For` entry. Only when a trusted proxy sets it.
    #[serde(default)]
    pub trust_forwarded_for: bool,
}

/// Flood limits. Defaults are starting values, not measured. `ticket_seconds` and `handshake_seconds` and the
/// per-member ticket cap change on reload; the queue size, the unauthenticated-connection cap and the two
/// per-IP rates are fixed at start (restart to change).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Queue between the UDP receiver and one channel task; excess media packets are dropped.
    pub packet_queue: usize,
    pub pending_tickets_per_member: usize,
    /// WebSocket connections that have not yet authenticated.
    pub unauthenticated_connections: usize,
    pub connections_per_minute_per_ip: usize,
    /// UDP packets per second per IP from sources the SFU has not pinned.
    pub stun_per_second_per_ip: usize,
    /// A join ticket must be used (first valid STUN check) within this time.
    pub ticket_seconds: u64,
    /// Time allowed for the Join and Offer messages.
    pub handshake_seconds: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            packet_queue: 1024,
            pending_tickets_per_member: 4,
            unauthenticated_connections: 32,
            connections_per_minute_per_ip: 10,
            stun_per_second_per_ip: 20,
            ticket_seconds: 30,
            handshake_seconds: 5,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelCfg {
    pub name: String,
}

#[derive(Clone, Deserialize)]
pub struct MemberCfg {
    pub name: String,
    pub token: String,
    /// Admits and removes the others. With no admin in the config, every member may join.
    #[serde(default)]
    pub admin: bool,
}

// Never print tokens.
impl std::fmt::Debug for MemberCfg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemberCfg").field("name", &self.name).field("token", &"<redacted>").field("admin", &self.admin).finish()
    }
}

pub const MIN_TOKEN_LEN: usize = 24;

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let cfg: Config = toml::from_str(text).map_err(|e| format!("config: {e}"))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load(path: &Path) -> Result<Config, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(m) = std::fs::metadata(path) {
                if m.permissions().mode() & 0o077 != 0 {
                    tracing::warn!("{} is readable by other users; it holds member tokens, use chmod 600", path.display());
                }
            }
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Self::parse(&text)
    }

    fn validate(&self) -> Result<(), String> {
        for (i, m) in self.members.iter().enumerate() {
            if m.name.is_empty() { return Err("config: member with empty name".into()); }
            if m.token.len() < MIN_TOKEN_LEN { return Err(format!("config: token for member '{}' is shorter than {MIN_TOKEN_LEN} characters", m.name)); }
            if self.members[..i].iter().any(|o| o.name == m.name) { return Err(format!("config: duplicate member '{}'", m.name)); }
            if self.members[..i].iter().any(|o| o.token == m.token) { return Err(format!("config: member '{}' shares a token with another member", m.name)); }
        }
        for (i, c) in self.channels.iter().enumerate() {
            if c.name.is_empty() { return Err("config: channel with empty name".into()); }
            if self.channels[..i].iter().any(|o| o.name == c.name) { return Err(format!("config: duplicate channel '{}'", c.name)); }
        }
        let l = &self.limits;
        if l.packet_queue == 0 || l.pending_tickets_per_member == 0 || l.ticket_seconds == 0 || l.handshake_seconds == 0 {
            return Err("config: limits must be greater than zero".into());
        }
        Ok(())
    }

    /// Find the member for a token. Compares against every token in constant time (no early exit on a match).
    pub fn member_for_token(&self, token: &str) -> Option<&MemberCfg> {
        let mut found: Option<&MemberCfg> = None;
        for m in &self.members {
            if bool::from(m.token.as_bytes().ct_eq(token.as_bytes())) { found = Some(m); }
        }
        found
    }

    pub fn member(&self, name: &str) -> Option<&MemberCfg> {
        self.members.iter().find(|m| m.name == name)
    }

    pub fn is_admin(&self, name: &str) -> bool {
        self.member(name).is_some_and(|m| m.admin)
    }

    pub fn needs_admission(&self) -> bool {
        self.members.iter().any(|m| m.admin)
    }

    pub fn has_channel(&self, name: &str) -> bool {
        self.channels.iter().any(|c| c.name == name)
    }
}

/// 256 random bits as 64 hex characters.
pub fn generate_token() -> String {
    (0..32).map(|_| format!("{:02x}", rand::random::<u8>())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
[server]
bind = "127.0.0.1:3478"
advertise = "127.0.0.1:3478"
http = "127.0.0.1:8080"
[[channel]]
name = "general"
[[member]]
name = "alice"
token = "aaaaaaaaaaaaaaaaaaaaaaaaaaaa"
[[member]]
name = "bob"
token = "bbbbbbbbbbbbbbbbbbbbbbbbbbbb"
"#;

    #[test]
    fn parses_and_finds_members() {
        let c = Config::parse(GOOD).unwrap();
        assert_eq!(c.limits.stun_per_second_per_ip, 20);
        assert_eq!(c.member_for_token("bbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap().name, "bob");
        assert!(c.member_for_token("bbbbbbbbbbbbbbbbbbbbbbbbbbb").is_none());
        assert!(c.member_for_token("").is_none());
        assert!(c.has_channel("general") && !c.has_channel("other"));
    }

    #[test]
    fn rejects_bad_configs() {
        assert!(Config::parse(&GOOD.replace("aaaaaaaaaaaaaaaaaaaaaaaaaaaa", "short")).is_err());
        assert!(Config::parse(&GOOD.replace("bbbbbbbbbbbbbbbbbbbbbbbbbbbb", "aaaaaaaaaaaaaaaaaaaaaaaaaaaa")).is_err());
        assert!(Config::parse(&GOOD.replace("name = \"bob\"", "name = \"alice\"")).is_err());
        assert!(Config::parse("[server]\n").is_err());
    }

    #[test]
    fn debug_never_shows_tokens() {
        let c = Config::parse(GOOD).unwrap();
        assert!(!format!("{c:?}").contains("aaaaaaaa"));
    }

    #[test]
    fn generated_tokens_are_long_and_distinct() {
        let (a, b) = (generate_token(), generate_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }
}
