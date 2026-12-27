//! Signaling messages shared by `sfu` and `client`. JSON text frames over a WebSocket.
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
/// Members per channel (plan: max 4).
pub const MAX_MEMBERS: usize = 4;
/// Audio m-lines the client offers for receiving: one per other member.
pub const RECV_SLOTS: usize = MAX_MEMBERS - 1;

/// H.264 payload types and the pinned profile-level-id: Constrained Baseline, level 4.0
/// (what VideoToolbox picks for 1080p30; confirmed in step 2). Level asymmetry is allowed.
pub const H264_PT: u8 = 102;
pub const H264_RTX_PT: u8 = 103;
pub const H264_PROFILE_LEVEL_ID: u32 = 0x42c028;

/// Codec set both ends use: Opus plus the one pinned H.264 entry (packetization-mode 1).
/// `clear_codecs` removes Opus too, so it is enabled again here.
pub fn media_config(cfg: str0m::RtcConfig) -> str0m::RtcConfig {
    let mut cfg = cfg.clear_codecs().enable_opus(true, false);
    cfg.codec_config().add_h264(H264_PT.into(), Some(H264_RTX_PT.into()), true, H264_PROFILE_LEVEL_ID);
    cfg
}

/// What a QR code carries to set up a client. The token is a secret, so there is no `Debug`.
#[derive(Serialize, Deserialize, Clone)]
pub struct JoinCode {
    pub server: String,
    pub channel: String,
    pub token: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Join { version: u32, channel: String, token: String },
    Offer { sdp: String },
    /// Tell the others this member is muted (the client also stops sending audio).
    Mute { muted: bool },
    /// Take the channel's single share slot; a current sharer is told to stop.
    ShareStart,
    ShareStop,
    /// Admin only: let a waiting member into this channel, from now on.
    Admit { name: String },
    /// Admin only: turn a waiting member away.
    Deny { name: String },
    /// Admin only: take back a member's admission and disconnect them.
    Kick { name: String },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Answer { sdp: String },
    Error { message: String },
    /// Full member list of the channel; sent on every change.
    Presence { members: Vec<MemberInfo> },
    /// Sent to a sharer who lost the slot.
    ShareStopped { reason: String },
    /// The join is held until an admin of the channel accepts it.
    Waiting,
    /// Sent to admins only, on every change: who is asking to join and who has been admitted.
    Admin { waiting: Vec<String>, admitted: Vec<String> },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MemberInfo {
    pub name: String,
    pub muted: bool,
    pub sharing: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let m = ClientMsg::Join { version: PROTOCOL_VERSION, channel: "g".into(), token: "t".into() };
        let s = serde_json::to_string(&m).unwrap();
        assert!(s.contains("\"type\":\"join\""));
        let _: ClientMsg = serde_json::from_str(&s).unwrap();
    }
}
