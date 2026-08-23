use crate::media::buffer::{MediaType, PutStatus, VideoFifoChannel};
use crate::media::frame_parser::judge_frametype;
use crate::media::rtp_sender::PlayInfo;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const RING_CAPACITY: usize = 2 * 1024 * 1024;

/// 使用 libc::poll(NULL, 0, ms) 实现高可靠毫秒休眠，避免在 32 位 uClibc 嵌入式环境下因 timespec 结构体差异导致 nanosleep 阻塞或断言 panic
#[inline]
fn safe_sleep_ms(ms: u64) {
    if ms == 0 {
        return;
    }
    unsafe {
        libc::poll(
            std::ptr::null_mut(),
            0,
            ms.min(i32::MAX as u64) as libc::c_int,
        );
    }
}

/// 基于 2MB 固定数组的首尾索引物理环形缓冲区 (Ring Buffer)
/// 严格对应用户 C 结构体: vec[2M], start, end, remain, used
pub struct FrameBuffer {
    vec: Vec<u8>, // 物理固定 2MB 内存块
    start: usize, // 读指针索引 (Head)
    end: usize,   // 写指针索引 (Tail)
    used: usize,  // 已存有效字节数
}

#[derive(Debug, Clone, Copy)]
pub struct FillResult {
    pub bytes_read: usize,
    pub buffer_full: bool,
}

impl FrameBuffer {
    pub fn new() -> Self {
        let mut vec = Vec::with_capacity(RING_CAPACITY);
        vec.resize(RING_CAPACITY, 0);
        Self {
            vec,
            start: 0,
            end: 0,
            used: 0,
        }
    }

    /// 获取环形缓冲区当前剩余的空闲容量 (remain)
    pub fn get_remain_size(&self) -> usize {
        RING_CAPACITY.saturating_sub(self.used)
    }

    /// 重置环形缓冲区首尾指针 (用于 Seek 回文件开头)
    pub fn reset(&mut self) {
        self.start = 0;
        self.end = 0;
        self.used = 0;
    }

    /// 从磁盘读取数据填充环形缓冲区的剩余空间 (remain)
    pub fn fill_from_file(&mut self, file: &mut File) -> std::io::Result<FillResult> {
        let remain = self.get_remain_size();
        if remain == 0 {
            return Ok(FillResult {
                bytes_read: 0,
                buffer_full: true,
            });
        }

        let mut total_read = 0;

        if self.end >= self.start {
            let chunk1_max = std::cmp::min(remain, RING_CAPACITY - self.end);
            if chunk1_max > 0 {
                let n1 = file.read(&mut self.vec[self.end..self.end + chunk1_max])?;
                self.end = (self.end + n1) % RING_CAPACITY;
                self.used += n1;
                total_read += n1;

                let new_remain = self.get_remain_size();
                if self.end == 0 && self.start > 0 && new_remain > 0 {
                    let chunk2_max = std::cmp::min(new_remain, self.start);
                    if chunk2_max > 0 {
                        let n2 = file.read(&mut self.vec[0..chunk2_max])?;
                        self.end = (self.end + n2) % RING_CAPACITY;
                        self.used += n2;
                        total_read += n2;
                    }
                }
            }
        } else {
            let chunk_max = std::cmp::min(remain, self.start - self.end);
            if chunk_max > 0 {
                let n = file.read(&mut self.vec[self.end..self.end + chunk_max])?;
                self.end = (self.end + n) % RING_CAPACITY;
                self.used += n;
                total_read += n;
            }
        }

        Ok(FillResult {
            bytes_read: total_read,
            buffer_full: false,
        })
    }

    /// 从环形缓冲区连续/跨界拷贝出指定的字节片段
    fn copy_bytes(&self, offset_from_start: usize, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        let real_start = (self.start + offset_from_start) % RING_CAPACITY;

        if real_start + len <= RING_CAPACITY {
            out.copy_from_slice(&self.vec[real_start..real_start + len]);
        } else {
            let part1_len = RING_CAPACITY - real_start;
            let part2_len = len - part1_len;
            out[..part1_len].copy_from_slice(&self.vec[real_start..RING_CAPACITY]);
            out[part1_len..].copy_from_slice(&self.vec[0..part2_len]);
        }

        out
    }

    /// 在 used 有效范围内辅助寻找起始码
    fn find_start_code_in_ring(&self, offset: usize) -> Option<(usize, usize)> {
        if self.used < 3 || offset + 3 > self.used {
            return None;
        }

        let max_idx = self.used - 3;
        for i in offset..=max_idx {
            let b0 = self.vec[(self.start + i) % RING_CAPACITY];
            let b1 = self.vec[(self.start + i + 1) % RING_CAPACITY];
            let b2 = self.vec[(self.start + i + 2) % RING_CAPACITY];

            if b0 == 0 && b1 == 0 && b2 == 1 {
                if i > 0 && self.vec[(self.start + i - 1) % RING_CAPACITY] == 0 {
                    return Some((i - 1, 4));
                } else {
                    return Some((i, 3));
                }
            }
        }

        None
    }

    /// 从环形缓冲区中提取出 1 个完整的视频帧（Access Unit，聚合 SPS+PPS+SEI 与 Slice）
    pub fn get_one_frame(&mut self, media_type: MediaType) -> Option<(Vec<u8>, bool)> {
        let (pos1, code_len1) = self.find_start_code_in_ring(0)?;

        if pos1 > 0 {
            self.start = (self.start + pos1) % RING_CAPACITY;
            self.used -= pos1;
        }

        let mut scan_offset = code_len1;
        let mut has_seen_vcl = false;
        let mut is_keyframe = false;

        let frame_len = loop {
            if scan_offset < self.used {
                let nalu_hdr = self.vec[(self.start + scan_offset) % RING_CAPACITY];
                match media_type {
                    MediaType::H265 => {
                        let n_type = (nalu_hdr >> 1) & 0x3F;
                        if (16..=21).contains(&n_type) || n_type == 32 || n_type == 33 {
                            is_keyframe = true;
                        }
                        if (0..=9).contains(&n_type) || (16..=21).contains(&n_type) {
                            has_seen_vcl = true;
                        }
                    }
                    _ => {
                        let n_type = nalu_hdr & 0x1F;
                        if n_type == 5 || n_type == 7 {
                            is_keyframe = true;
                        }
                        if n_type == 1 || n_type == 5 {
                            has_seen_vcl = true;
                        }
                    }
                }
            }

            let (pos2, code_len2) = match self.find_start_code_in_ring(scan_offset) {
                Some(res) => res,
                None => return None,
            };

            if has_seen_vcl {
                break pos2;
            }

            scan_offset = pos2 + code_len2;
        };

        let frame_data = self.copy_bytes(0, frame_len);
        self.start = (self.start + frame_len) % RING_CAPACITY;
        self.used -= frame_len;

        Some((frame_data, is_keyframe))
    }

    /// 当文件已读取到 EOF 时，提取环形缓冲区中最后剩余的残余帧
    pub fn get_last_frame(&mut self, media_type: MediaType) -> Option<(Vec<u8>, bool)> {
        let (pos1, code_len1) = self.find_start_code_in_ring(0)?;
        if pos1 > 0 {
            self.start = (self.start + pos1) % RING_CAPACITY;
            self.used -= pos1;
        }
        if self.used == 0 {
            return None;
        }
        let nalu_hdr = if code_len1 < self.used {
            self.vec[(self.start + code_len1) % RING_CAPACITY]
        } else {
            0
        };
        let is_keyframe = match media_type {
            MediaType::H265 => {
                let n_type = (nalu_hdr >> 1) & 0x3F;
                (16..=21).contains(&n_type) || n_type == 32 || n_type == 33
            }
            _ => {
                let n_type = nalu_hdr & 0x1F;
                n_type == 5 || n_type == 7
            }
        };
        let frame_len = self.used;
        let frame_data = self.copy_bytes(0, frame_len);
        self.start = (self.start + frame_len) % RING_CAPACITY;
        self.used = 0;
        Some((frame_data, is_keyframe))
    }
}

/// 公元纪年转 Unix 时间戳 (秒)
fn date_to_epoch_secs(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64) -> i64 {
    let days_before_month = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let y = year - 1970;
    let leap_years = (year - 1969) / 4 - (year - 1901) / 100 + (year - 1601) / 400;
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);

    let m_idx = (month.clamp(1, 12) - 1) as usize;
    let mut day_of_year = days_before_month[m_idx] + (day - 1);
    if is_leap && month > 2 {
        day_of_year += 1;
    }

    let days_since_epoch = y * 365 + leap_years + day_of_year;
    let local_epoch = days_since_epoch * 86400 + hour * 3600 + min * 60 + sec;
    local_epoch - 8 * 3600 // 减去东八区 (+8h = 28800s) 换算为标准 UTC Unix 时间戳
}

/// 解析文件名（如 2026-05-21T17-26-52.h265）中的起始 Unix 时间戳
fn parse_filename_timestamp(video_path: &str) -> i64 {
    let path_obj = std::path::Path::new(video_path);
    let name = path_obj.file_name().and_then(|s| s.to_str()).unwrap_or("");

    let bytes = name.as_bytes();
    for i in 0..bytes.len().saturating_sub(18) {
        if bytes[i + 4] == b'-'
            && bytes[i + 7] == b'-'
            && (bytes[i + 10] == b'T' || bytes[i + 10] == b'_' || bytes[i + 10] == b'-')
            && bytes[i + 13] == b'-'
            && bytes[i + 16] == b'-'
        {
            let year = std::str::from_utf8(&bytes[i..i + 4])
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            let month = std::str::from_utf8(&bytes[i + 5..i + 7])
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            let day = std::str::from_utf8(&bytes[i + 8..i + 10])
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            let hour = std::str::from_utf8(&bytes[i + 11..i + 13])
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            let min = std::str::from_utf8(&bytes[i + 14..i + 16])
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            let sec = std::str::from_utf8(&bytes[i + 17..i + 19])
                .ok()
                .and_then(|s| s.parse::<i64>().ok());

            if let (Some(y), Some(m), Some(d), Some(h), Some(mi), Some(s)) =
                (year, month, day, hour, min, sec)
            {
                return date_to_epoch_secs(y, m, d, h, mi, s);
            }
        }
    }
    0
}

/// 计算绝对时间戳相对于文件头的相对秒数
fn calc_rel_sec(video_path: &str, abs_timestamp: i32) -> i32 {
    if abs_timestamp <= 0 {
        return 0;
    }
    let file_start_ts = parse_filename_timestamp(video_path);
    if file_start_ts > 0 && (abs_timestamp as i64) >= file_start_ts {
        (abs_timestamp as i64 - file_start_ts) as i32
    } else {
        abs_timestamp // 若未能从文件名匹配到绝对时间，保底直接作为相对秒数使用
    }
}

/// 从配套的 .idx 索引文件中通过二分查找精准读取小于等于 target_sec 的最接近 I 帧偏移量 (file_offset)
fn read_index_offset(video_path: &str, target_sec: i32) -> u64 {
    if target_sec <= 0 {
        return 0;
    }
    let target_sec = target_sec as u32;
    let path_obj = std::path::Path::new(video_path);
    let parent = path_obj
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""));
    let file_name = path_obj.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let idx_path = parent.join(format!(".{}.idx", file_name));

    let mut f = match std::fs::File::open(&idx_path) {
        Ok(f) => f,
        Err(_) => return 0,
    };

    let total_bytes = match f.seek(SeekFrom::End(0)) {
        Ok(len) => len,
        Err(_) => return 0,
    };

    let item_count = total_bytes / 16;
    if item_count == 0 {
        return 0;
    }

    let mut low = 0u64;
    let mut high = item_count - 1;
    let mut best_offset = 0u64;
    let mut best_sec = 0u32;
    let mut buf = [0u8; 16];

    while low <= high {
        let mid = low + (high - low) / 2;
        if f.seek(SeekFrom::Start(mid * 16)).is_err() {
            break;
        }
        if f.read_exact(&mut buf).is_err() {
            break;
        }

        let rel_sec = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let offset = u64::from_ne_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]);

        if rel_sec <= target_sec {
            best_offset = offset;
            best_sec = rel_sec;
            low = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            high = mid - 1;
        }
    }

    logi!(
        "[IDX Lookup] Target: {}s ➔ Matched I-Frame at {}s (file offset: {} bytes)",
        target_sec,
        best_sec,
        best_offset
    );

    best_offset
}

/// 启动视频文件推流/回放线程（支持多文件连续播放，物理环形缓冲区 + 懒检测架构）
pub fn start_video_file_test(
    file_paths: Vec<String>,
    fifo: Arc<VideoFifoChannel>,
    rtp_info: Arc<PlayInfo>,
    media_type: MediaType,
    start_time: i32,
    end_time: i32,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let res = std::panic::catch_unwind(|| {
            if file_paths.is_empty() {
                loge!("[File Stream] Provided file list is empty, cannot stream!");
                return;
            }
            // logi!(
            //     "Started video file reader thread, {} files, range: {}s ~ {}s: {:#?}",
            //     file_paths.len(),
            //     start_time,
            //     end_time,
            //     file_paths
            // );

            let is_download = start_time == -1 && end_time == -1;
            let rel_start = if start_time > 0 {
                calc_rel_sec(&file_paths[0], start_time)
            } else {
                0
            };
            let slocal = if rel_start > 0 {
                read_index_offset(&file_paths[0], rel_start)
            } else {
                0
            };

            let last_file_idx = file_paths.len() - 1;
            let rel_end = if end_time > 0 {
                calc_rel_sec(&file_paths[last_file_idx], end_time)
            } else {
                0
            };
            let elocal = if end_time > 0 {
                let offset = read_index_offset(&file_paths[last_file_idx], rel_end);
                if offset > 0 { offset } else { u64::MAX }
            } else {
                u64::MAX
            };

            let mut file_idx = 0;
            let mut file = loop {
                if rtp_info.quit.load(Ordering::Relaxed) {
                    return;
                }
                match std::fs::File::open(&file_paths[file_idx]) {
                    Ok(mut f) => {
                        if slocal > 0 {
                            if let Err(e) = f.seek(std::io::SeekFrom::Start(slocal)) {
                                logw!(
                                    "[File Seek] Failed to seek first file to offset {} bytes: {}",
                                    slocal,
                                    e
                                );
                            } else {
                                logi!(
                                    "[File Seek] Positioned to start time {}s (offset: {} bytes)",
                                    start_time,
                                    slocal
                                );
                            }
                        }
                        break f;
                    }
                    Err(e) => {
                        loge!(
                            "[File Open Error] Path: {}, error: {}, retrying in 5s",
                            file_paths[file_idx],
                            e
                        );
                        safe_sleep_ms(5000);
                    }
                }
            };

            let mut file_sendsize: u64 = slocal;

            logi!(
                "Successfully opened file [{}/{}] {}, 2MB ring buffer (start offset: {} bytes, end offset: {} bytes)",
                file_idx + 1,
                file_paths.len(),
                file_paths[file_idx],
                file_sendsize,
                if elocal == u64::MAX { 0 } else { elocal }
            );

            let mut resolved_media_type = media_type;
            let mut frame_interval_ms = 66u64;
            let mut fps_count = 15u64;
            let mut judgement = media_type != MediaType::Unknown;

            // 无论 media_type 是否已知，都尝试从 SPS 探测帧率
            // 若 media_type == Unknown，则同时探测编码格式
            if let Ok(mut detect_file) = std::fs::File::open(&file_paths[0]) {
                let mut detect_buf = [0u8; 256 * 1024];
                if let Ok(n) = detect_file.read(&mut detect_buf) {
                    if let Some((detected_type, fps)) = judge_frametype(&detect_buf[..n]) {
                        let safe_fps = if fps == 0 { 15 } else { fps };
                        if !judgement {
                            // 类型未知时，使用探测到的编码格式
                            resolved_media_type = detected_type;
                        }
                        frame_interval_ms = 1000 / safe_fps;
                        fps_count = safe_fps;
                        judgement = true;
                        logn!(
                            "[Auto Detect] Codec: {:?}, FPS: {} (frame interval: {}ms)",
                            resolved_media_type,
                            safe_fps,
                            frame_interval_ms
                        );
                    }
                }
            }
            if !judgement {
                resolved_media_type = MediaType::H264;
                logn!("[Auto Detect Fallback] Using default H264 codec, fps=15");
            } else if media_type != MediaType::Unknown {
                logi!(
                    "[Fixed Config] Codec: {:?}, FPS: {} (frame interval: {}ms)",
                    resolved_media_type,
                    fps_count,
                    frame_interval_ms
                );
            }

            let mut frame_buf = FrameBuffer::new();
            let mut timestamp: u64 = 0;
            let mut frame_count: u64 = 0;
            let mut io_retry_count: u32 = 0;

            while !rtp_info.quit.load(Ordering::Relaxed) {
                if !rtp_info.is_playing.load(Ordering::Relaxed) {
                    safe_sleep_ms(50);
                    continue;
                }

                let (frame_bytes, is_keyframe) = match frame_buf.get_one_frame(resolved_media_type)
                {
                    Some(f) => f,
                    None => match frame_buf.fill_from_file(&mut file) {
                        Ok(res) => {
                            io_retry_count = 0;
                            if res.bytes_read == 0 {
                                if res.buffer_full {
                                    safe_sleep_ms(10);
                                    continue;
                                }

                                if file_idx == last_file_idx {
                                    if let Some((last_bytes, is_kf)) =
                                        frame_buf.get_last_frame(resolved_media_type)
                                    {
                                        let _ = if is_download {
                                            fifo.ring_put_timeout(
                                                &last_bytes,
                                                is_kf,
                                                timestamp,
                                                resolved_media_type as i32,
                                                std::time::Duration::from_millis(200),
                                                &rtp_info.quit,
                                            )
                                        } else {
                                            fifo.ring_put(
                                                &last_bytes,
                                                is_kf,
                                                timestamp,
                                                resolved_media_type as i32,
                                            )
                                        };
                                        frame_count += 1;
                                    }
                                    logi!(
                                        "[Playback EOF] Reached end of last file, sent {} frames total, exiting thread",
                                        frame_count
                                    );
                                    rtp_info.quit.store(true, Ordering::Relaxed);
                                    return;
                                }

                                file_idx += 1;
                                match std::fs::File::open(&file_paths[file_idx]) {
                                    Ok(f) => {
                                        logi!(
                                            "[File Switch] Successfully opened file {}/{}: {}",
                                            file_idx + 1,
                                            file_paths.len(),
                                            file_paths[file_idx]
                                        );
                                        file = f;
                                        file_sendsize = 0;
                                        frame_buf.reset();
                                        continue;
                                    }
                                    Err(e) => {
                                        loge!(
                                            "[File Open Error] Path: {}, error: {}",
                                            file_paths[file_idx],
                                            e
                                        );
                                        rtp_info.quit.store(true, Ordering::Relaxed);
                                        return;
                                    }
                                }
                            }
                            continue;
                        }
                        Err(e) => {
                            io_retry_count += 1;
                            logw!(
                                "[SD Card / IO Warning] Read file failed (retry {}/5): Path {}, error: {}",
                                io_retry_count,
                                file_paths[file_idx],
                                e
                            );
                            if io_retry_count >= 5 {
                                loge!(
                                    "[SD Card / IO Error] Continuous IO failures reached limit (card unplugged or corrupted): Path {}, stopping thread",
                                    file_paths[file_idx]
                                );
                                rtp_info.quit.store(true, Ordering::Relaxed);
                                return;
                            }
                            safe_sleep_ms(200);
                            if rtp_info.quit.load(Ordering::Relaxed) {
                                return;
                            }
                            continue;
                        }
                    },
                };

                if file_idx == last_file_idx && elocal != u64::MAX && file_sendsize >= elocal {
                    logi!(
                        "[Playback End] Reached end time {}s (target offset: {} bytes, sent: {} bytes), exiting thread",
                        end_time,
                        elocal,
                        file_sendsize
                    );
                    rtp_info.quit.store(true, Ordering::Relaxed);
                    return;
                }

                file_sendsize += frame_bytes.len() as u64;

                if !judgement {
                    if let Some((detected_type, fps)) = judge_frametype(&frame_bytes) {
                        let safe_fps = if fps == 0 { 15 } else { fps };
                        resolved_media_type = detected_type;
                        frame_interval_ms = 1000 / safe_fps;
                        judgement = true;
                        logn!(
                            "[Auto Detect Success] Codec: {:?}, FPS: {} (frame interval: {}ms)",
                            resolved_media_type,
                            safe_fps,
                            frame_interval_ms
                        );
                    }
                }

                let status = if is_download {
                    fifo.ring_put_timeout(
                        &frame_bytes,
                        is_keyframe,
                        timestamp,
                        resolved_media_type as i32,
                        std::time::Duration::from_millis(200),
                        &rtp_info.quit,
                    )
                } else {
                    fifo.ring_put(
                        &frame_bytes,
                        is_keyframe,
                        timestamp,
                        resolved_media_type as i32,
                    )
                };
                frame_count += 1;

                match status {
                    PutStatus::Ok => {
                        if frame_count % 300 == 0 {
                            logi!(
                                "Ring stream normal: frame {}, size {} bytes, keyframe: {}, timestamp: {}ms",
                                frame_count,
                                frame_bytes.len(),
                                is_keyframe,
                                timestamp
                            );
                        }
                    }
                    PutStatus::QueueWasFull => {
                        logw!(
                            "[Warning] Frame {} written but FIFO queue was full, dropped oldest frame",
                            frame_count
                        );
                    }
                    PutStatus::BufferPoolEmpty => {
                        loge!(
                            "[Write Failed] Frame {}: Buffer pool empty! Dropped frame!",
                            frame_count
                        );
                    }
                    PutStatus::ExceedsMaxSize => {
                        loge!(
                            "[Write Failed] Frame {}: Exceeds memory size limit! Dropped frame!",
                            frame_count
                        );
                    }
                    PutStatus::QueueFullAfterDrop => {
                        loge!(
                            "[Write Failed] Frame {}: Queue full after drop!",
                            frame_count
                        );
                    }
                    PutStatus::Disconnected => {
                        loge!(
                            "[Write Interrupted] Frame {}: FIFO channel disconnected (consumer dropped), exiting thread",
                            frame_count
                        );
                        break;
                    }
                    PutStatus::ChannelNotFound => {
                        loge!(
                            "[Write Interrupted] Frame {}: FIFO channel/session cleaned up, exiting thread",
                            frame_count
                        );
                        break;
                    }
                }

                let speed = if !is_download {
                    let s = rtp_info.speedup.load(Ordering::Relaxed);
                    if s > 0.0 { s } else { 1.0 }
                } else {
                    1.0
                };
                let actual_interval_ms = ((frame_interval_ms as f32) / speed) as u64;

                timestamp += actual_interval_ms;

                // 预热窗口：前 3 帧不 sleep，让 FIFO 提前填充 1-2 帧做抗抖动缓冲
                // 上限固定为 3 而非 fps_count，避免短片段所有帧都在预热窗口内被瞬间推完
                if !is_download && frame_count > 3 {
                    if actual_interval_ms > 0 {
                        safe_sleep_ms(actual_interval_ms);
                    }
                }
            }

            rtp_info.quit.store(true, Ordering::Relaxed);
            logi!("Video file reader thread exited cleanly");
        });

        if let Err(e) = res {
            loge!("[Fatal Error] Video file reader thread panicked: {:?}", e);
        }
    })
}
