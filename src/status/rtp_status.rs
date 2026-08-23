use std::sync::{OnceLock, RwLock};

/// RTP 状态结构体
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtpStatus {
    pub channel_number: usize,
    pub stream_id: u32,
    pub is_quit: bool,
}

static GLOBAL_RTP_STATUS: OnceLock<RwLock<Vec<RtpStatus>>> = OnceLock::new();

fn get_status_vec() -> &'static RwLock<Vec<RtpStatus>> {
    GLOBAL_RTP_STATUS.get_or_init(|| RwLock::new(Vec::new()))
}

/// 设置指定通道的 RTP 推流状态 (stream_id, is_quit)
pub fn set_rtp_status(channel_number: usize, stream_id: u32, is_quit: bool) {
    let status_lock = get_status_vec();
    let mut vec = status_lock.write().unwrap_or_else(|e| e.into_inner());

    if channel_number >= vec.len() {
        for i in vec.len()..=channel_number {
            vec.push(RtpStatus {
                channel_number: i,
                stream_id: 0,
                is_quit: true,
            });
        }
    }
    vec[channel_number] = RtpStatus {
        channel_number,
        stream_id,
        is_quit,
    };
}

/// 获取指定通道的完整 RTP 状态结构体
pub fn get_rtp_status(channel_number: usize) -> Option<RtpStatus> {
    let status_lock = get_status_vec();
    let vec = status_lock.read().unwrap_or_else(|e| e.into_inner());
    vec.get(channel_number).copied()
}

/// 单独获取指定通道的推流是否退出状态 (is_quit)
pub fn get_rtp_is_quit(channel_number: usize) -> Option<bool> {
    get_rtp_status(channel_number).map(|s| s.is_quit)
}

/// 单独获取指定通道的码流 ID (stream_id，0:主码流, 1:子码流等)
pub fn get_rtp_stream_id(channel_number: usize) -> Option<u32> {
    get_rtp_status(channel_number).map(|s| s.stream_id)
}

/// 获取所有通道的 RTP 状态列表
pub fn get_all_rtp_status() -> Vec<RtpStatus> {
    let status_lock = get_status_vec();
    let vec = status_lock.read().unwrap_or_else(|e| e.into_inner());
    vec.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rtp_status_set_get() {
        set_rtp_status(0, 1, false);
        let stat0 = get_rtp_status(0);
        assert_eq!(
            stat0,
            Some(RtpStatus {
                channel_number: 0,
                stream_id: 1,
                is_quit: false
            })
        );
        assert_eq!(get_rtp_is_quit(0), Some(false));
        assert_eq!(get_rtp_stream_id(0), Some(1));

        set_rtp_status(2, 0, true);
        let stat2 = get_rtp_status(2);
        assert_eq!(
            stat2,
            Some(RtpStatus {
                channel_number: 2,
                stream_id: 0,
                is_quit: true
            })
        );
        assert_eq!(get_rtp_is_quit(2), Some(true));
        assert_eq!(get_rtp_stream_id(2), Some(0));

        let all = get_all_rtp_status();
        assert!(all.len() >= 3);
        assert_eq!(all[0].stream_id, 1);
        assert_eq!(all[0].is_quit, false);
        assert_eq!(all[2].is_quit, true);
    }
}
