#[derive(Debug)]
pub struct SipParameters {
    pub sip_server_id: String,
    pub sip_server_domain: String,
    pub sip_server_ip: String,
    pub sip_server_port: i32,
    pub sip_device_ip: String,
    pub sip_device_port: i32,
    pub sip_device_id: String,   // 主设备国标 ID
    pub sip_device_name: String, // 主设备名称
    pub sip_manufacturer: String,
    pub sip_model: String,
    pub sip_firmware_version: String,
    pub sip_username: String,
    pub sip_device_password: String,
    pub sip_expires: i32,
    pub sip_keeplive_interval: u32,
    pub is_secure: i32,
    pub trans_type: GB28181TransType,
    pub registerid: i32,
    pub channel_num: u32,
    pub channels: Vec<ChannelInfo>,
}
impl SipParameters {
    /// 根据通道 ID 快速查找 ChannelInfo 引用
    pub fn find_channel(&self, channel_id: &str) -> Option<&ChannelInfo> {
        self.channels.iter().find(|c| c.channel_id == channel_id)
    }
    /// 根据通道 ID 快速查找 ChannelInfo 可变引用
    pub fn find_channel_mut(&mut self, channel_id: &str) -> Option<&mut ChannelInfo> {
        self.channels
            .iter_mut()
            .find(|c| c.channel_id == channel_id)
    }
}
#[derive(Debug, Clone)]
pub struct ChannelInfo {
    pub channel_number: u32,
    pub channel_id: String, // 通道 ID
    pub channel_play_port: String,
    pub channel_playback_port: String,
    pub name: String,         // 通道名称 (如 "Camera_01")
    pub manufacturer: String, // 厂家
    pub model: String,        // 型号
    pub status: String,       // "ON" 或 "OFF"
    pub channel_path: String,
}
#[derive(Debug)]
pub enum GB28181TransType {
    GB28181TransTypeUDP,
    GB28181TransTypeTCP,
}

#[derive(Debug, Clone)]
pub struct FileInfo {
    pub file_name: String,
    pub start_time: String,
    pub end_time: String,
}

// Linux 内核原生 statx 时间戳结构体 (16 字节)
#[repr(C)]
#[derive(Debug, Default, Copy, Clone)]
pub struct StatxTimestamp {
    pub tv_sec: i64,
    pub tv_nsec: u32,
    pub __statx_pad: i32,
}

// Linux 内核原生 statx 结构体 (256 字节，对齐 uapi/linux/stat.h)
#[repr(C)]
#[derive(Debug, Default, Copy, Clone)]
pub struct Statx {
    /* 0x00 */
    pub stx_mask: u32,
    pub stx_blksize: u32,
    pub stx_attributes: u64,
    /* 0x10 */
    pub stx_nlink: u32,
    pub stx_uid: u32,
    pub stx_gid: u32,
    pub stx_mode: u16,
    pub __spare0: [u16; 1],
    /* 0x20 */
    pub stx_ino: u64,
    pub stx_size: u64,
    pub stx_blocks: u64,
    pub stx_attributes_mask: u64,
    /* 0x40 */
    pub stx_atime: StatxTimestamp,
    pub stx_btime: StatxTimestamp,
    pub stx_ctime: StatxTimestamp,
    pub stx_mtime: StatxTimestamp, // 0x70: 64位 UTC 秒级时间戳
    /* 0x80 */
    pub stx_rdev_major: u32,
    pub stx_rdev_minor: u32,
    pub stx_dev_major: u32,
    pub stx_dev_minor: u32,
    /* 0x90 */
    pub stx_mnt_id: u64,
    pub __spare2: u64,
    /* 0xa0 */
    pub __spare3: [u64; 12],
    /* 0x100 = 256 字节 */
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gb28181Sdp {
    pub session_name: String,
    pub remote_ip: String,
    pub remote_port: u16,
    pub ssrc: String,
    pub is_tcp: bool,
    pub connect_protocol: String,
    pub is_setup_active: Option<bool>,
    pub stream_id: Option<String>,
    pub start_time: u64,
    pub end_time: u64,
}

impl Gb28181Sdp {
    pub fn parse(sdp_str: &str) -> anyhow::Result<Self> {
        let mut remote_ip = String::new();
        let mut remote_port: u16 = 0;
        let mut ssrc = String::new();
        let mut is_tcp = false;
        let mut is_setup_active = None;
        let mut session_name = String::new();
        let mut connect_protocol = String::new();
        let mut stream_id = None;
        let mut start_time: u64 = 0;
        let mut end_time: u64 = 0;

        for line in sdp_str.lines() {
            let line = line.trim();
            if line.starts_with("c=IN IP4 ") {
                remote_ip = line["c=IN IP4 ".len()..].trim().to_string();
            } else if line.starts_with("m=video ") {
                // 例如: "m=video 6000 RTP/AVP 96" 或 "m=video 6000 TCP/RTP/AVP 96"
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 3 {
                    remote_port = parts[1].parse().unwrap_or(0);
                    if parts[2].to_uppercase().contains("TCP") {
                        is_tcp = true;
                    }
                    connect_protocol = parts[2].to_uppercase();
                }
            } else if line.starts_with("y=") {
                ssrc = line["y=".len()..].trim().to_string();
            } else if line.starts_with("a=setup:") {
                let setup_type = line["a=setup:".len()..].trim();
                if setup_type == "active" {
                    is_setup_active = Some(true);
                } else if setup_type == "passive" {
                    is_setup_active = Some(false);
                }
            } else if line.starts_with("s=") {
                session_name = line["s=".len()..].trim().to_string();
            } else if line.starts_with("a=stream:") {
                stream_id = Some(line["a=stream:".len()..].trim().to_string());
            } else if line.starts_with("t=") {
                let content = line["t=".len()..].trim();
                let parts: Vec<&str> = content.split_whitespace().collect();
                if parts.len() >= 2 {
                    start_time = parts[0].parse().unwrap_or(0);
                    end_time = parts[1].parse().unwrap_or(0);
                }
            }
        }

        if remote_ip.is_empty() {
            return Err(anyhow::anyhow!("SDP 缺失 remote_ip (c=IN IP4)"));
        }
        if remote_port == 0 {
            return Err(anyhow::anyhow!("SDP 缺失 remote_port (m=video)"));
        }

        Ok(Self {
            session_name,
            remote_ip,
            remote_port,
            ssrc,
            is_tcp,
            connect_protocol,
            is_setup_active,
            stream_id,
            start_time,
            end_time,
        })
    }
}
