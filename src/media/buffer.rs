use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

/// 媒体编码类型（对应 C 端的 media_type_t）
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    H264 = 0,  // H.264 视频
    H265 = 1,  // H.265 视频
    Aac = 2,   // AAC 音频
    G711a = 3, // G.711A 音频
    G711u = 4,
    Unknown = -1, // 未知/未指定类型
}

impl From<i32> for MediaType {
    fn from(val: i32) -> Self {
        match val {
            0 => MediaType::H264,
            1 => MediaType::H265,
            2 => MediaType::Aac,
            3 => MediaType::G711a,
            4 => MediaType::G711u,
            _ => MediaType::Unknown,
        }
    }
}

impl From<MediaType> for i32 {
    fn from(kind: MediaType) -> Self {
        kind as i32
    }
}

/// put 操作的结果状态码，用于 FFI 场景下 C 端判断具体失败原因
#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum PutStatus {
    Ok = 0,               // 成功写入
    BufferPoolEmpty = -1, // 空闲 buffer 池耗尽，本帧直接丢弃
    ExceedsMaxSize = -2,  // 超过内存总量限制，拒绝扩容，本帧丢弃
    QueueWasFull = -3,    // 队列已满，已自动丢弃最旧一帧腾位置，新帧写入成功。
    // 注意：此时写入是【成功】的，只是附带了丢帧警告。C 端不应将其当作写入失败处理，
    // 而是可以据此自行决定是否要调用 ringreset_fifochn()。
    QueueFullAfterDrop = -4, // 队列满，丢最旧帧腾位后仍写入失败（极端并发情况），本帧也被丢弃
    Disconnected = -5,       // channel 已断开
    ChannelNotFound = -6,    // 指定的 chn_num 对应的 FIFO 不存在
}

pub struct VideoFrame {
    pub buffer: Vec<u8>,
    pub len: usize,
    pub is_keyframe: bool,
    pub timestamp: u64,
    pub frame_type: i32,
    pub free_sender: Sender<Vec<u8>>,
}

impl VideoFrame {
    /// 获取强类型的媒体编码类型 MediaType
    pub fn media_type(&self) -> MediaType {
        MediaType::from(self.frame_type)
    }
}

impl Drop for VideoFrame {
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.buffer);
        buf.clear();
        let _ = self.free_sender.try_send(buf);
    }
}

pub struct VideoFifoChannel {
    free_sender: Sender<Vec<u8>>,
    free_receiver: Receiver<Vec<u8>>,
    sender: Sender<VideoFrame>,
    receiver: Receiver<VideoFrame>,
    total_mem_bytes: Arc<AtomicUsize>,
    max_total_size: usize,
    dropped_frames: Arc<AtomicUsize>,
}

impl VideoFifoChannel {
    pub fn new(n_max: usize, init_buf_size: usize, max_total_size: usize) -> Self {
        let (free_sender, free_receiver) = bounded(n_max);
        let (sender, receiver) = bounded(n_max);

        for _ in 0..n_max {
            let _ = free_sender.send(vec![0u8; init_buf_size]);
        }

        let total_mem_bytes = Arc::new(AtomicUsize::new(n_max * init_buf_size));
        let dropped_frames = Arc::new(AtomicUsize::new(0));

        Self {
            free_sender,
            free_receiver,
            sender,
            receiver,
            total_mem_bytes,
            max_total_size,
            dropped_frames,
        }
    }

    /// 【Put 端】非阻塞写入：从 free_pool 弹出预分配 Buffer 填充并发送
    pub fn ring_put(
        &self,
        data: &[u8],
        is_keyframe: bool,
        timestamp: u64,
        frame_type: i32,
    ) -> PutStatus {
        let req_size = data.len();

        // 1. 从 free_receiver 中尝试获取空闲 Buffer，无空闲则丢帧
        let mut buf = match self.free_receiver.try_recv() {
            Ok(b) => b,
            Err(_) => {
                let drops = self.dropped_frames.fetch_add(1, Ordering::Relaxed);
                if drops % 30 == 0 {
                    eprintln!("[Put] Buffer 已经耗尽，累计丢弃帧数: {}！", drops + 1);
                }
                return PutStatus::BufferPoolEmpty;
            }
        };

        buf.clear();

        // 2. 检查容量并按需 CAS 原子抢占额度扩容（修复 Check-Then-Act 竞争）
        let current_cap = buf.capacity();
        if req_size > current_cap {
            let add_size = req_size - current_cap;
            let result = self.total_mem_bytes.fetch_update(
                Ordering::AcqRel,
                Ordering::Relaxed,
                |current_mem| {
                    if current_mem + add_size > self.max_total_size {
                        None // 超出限制，阻止更新
                    } else {
                        Some(current_mem + add_size)
                    }
                },
            );

            if result.is_err() {
                let drops = self.dropped_frames.fetch_add(1, Ordering::Relaxed);
                if drops % 30 == 0 {
                    eprintln!(
                        "[Put] 超过总内存限制，拒绝扩容，累计丢弃帧数: {}！",
                        drops + 1
                    );
                }
                let _ = self.free_sender.try_send(buf);
                return PutStatus::ExceedsMaxSize;
            }

            buf.reserve_exact(req_size);
        }

        // 3. 填充数据
        buf.extend_from_slice(data);

        let frame = VideoFrame {
            buffer: buf,
            len: req_size,
            is_keyframe,
            timestamp,
            frame_type,
            free_sender: self.free_sender.clone(),
        };

        // 4. 非阻塞推入 Channel
        match self.sender.try_send(frame) {
            Ok(_) => PutStatus::Ok,
            Err(TrySendError::Full(new_frame)) => {
                match self.receiver.try_recv() {
                    Ok(oldest) => drop(oldest),
                    Err(_) => {}
                }

                let drops = self.dropped_frames.fetch_add(1, Ordering::Relaxed);

                match self.sender.try_send(new_frame) {
                    Ok(_) => {
                        let free_count = self.free_receiver.len();
                        let busy_count = self.sender.len();
                        eprintln!(
                            "[Put] buff full, 丢弃最旧帧腾位。free={}, busy={}, 累计丢帧={}",
                            free_count,
                            busy_count,
                            drops + 1
                        );
                        PutStatus::QueueWasFull
                    }
                    Err(TrySendError::Full(_again)) => {
                        let drops2 = self.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        let free_count2 = self.free_receiver.len();
                        let busy_count2 = self.sender.len();
                        eprintln!(
                            "[Put] buff full, 丢最旧帧后仍写入失败，本帧也丢弃。free={}, busy={}, 累计丢帧={}",
                            free_count2,
                            busy_count2,
                            drops2 + 1
                        );
                        PutStatus::QueueFullAfterDrop
                    }
                    Err(TrySendError::Disconnected(_)) => PutStatus::Disconnected,
                }
            }
            Err(TrySendError::Disconnected(_)) => PutStatus::Disconnected,
        }
    }

    /// 【Put 端】阻塞/带超时写入：专用于录像下载（Download）等不允许丢帧的文件生产者（带背压流控）
    pub fn ring_put_timeout(
        &self,
        data: &[u8],
        is_keyframe: bool,
        timestamp: u64,
        frame_type: i32,
        timeout: std::time::Duration,
        quit: &std::sync::atomic::AtomicBool,
    ) -> PutStatus {
        let req_size = data.len();

        // 1. 阻塞等待空闲 Buffer，直到网络发送端释放归还或 quit 为 true
        let mut buf = loop {
            if quit.load(Ordering::Relaxed) {
                return PutStatus::Disconnected;
            }
            match self.free_receiver.recv_timeout(timeout) {
                Ok(b) => break b,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if quit.load(Ordering::Relaxed) {
                        return PutStatus::Disconnected;
                    }
                    continue;
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    return PutStatus::Disconnected;
                }
            }
        };

        buf.clear();

        // 2. 检查容量并按需 CAS 原子抢占额度扩容
        let current_cap = buf.capacity();
        if req_size > current_cap {
            let add_size = req_size - current_cap;
            let result = self.total_mem_bytes.fetch_update(
                Ordering::AcqRel,
                Ordering::Relaxed,
                |current_mem| {
                    if current_mem + add_size > self.max_total_size {
                        None // 超出限制，阻止更新
                    } else {
                        Some(current_mem + add_size)
                    }
                },
            );

            if result.is_err() {
                let drops = self.dropped_frames.fetch_add(1, Ordering::Relaxed);
                if drops % 30 == 0 {
                    eprintln!(
                        "[Put Timeout] 超过总内存限制，拒绝扩容，累计丢弃帧数: {}！",
                        drops + 1
                    );
                }
                let _ = self.free_sender.try_send(buf);
                return PutStatus::ExceedsMaxSize;
            }

            buf.reserve_exact(req_size);
        }

        // 3. 填充数据
        buf.extend_from_slice(data);

        let mut frame = VideoFrame {
            buffer: buf,
            len: req_size,
            is_keyframe,
            timestamp,
            frame_type,
            free_sender: self.free_sender.clone(),
        };

        // 4. 阻塞推入 Channel（等待消费端有空位）
        loop {
            if quit.load(Ordering::Relaxed) {
                return PutStatus::Disconnected;
            }
            match self.sender.send_timeout(frame, timeout) {
                Ok(_) => return PutStatus::Ok,
                Err(crossbeam_channel::SendTimeoutError::Timeout(f)) => {
                    if quit.load(Ordering::Relaxed) {
                        return PutStatus::Disconnected;
                    }
                    frame = f;
                    continue;
                }
                Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => {
                    return PutStatus::Disconnected;
                }
            }
        }
    }

    /// 清空当前队列中所有待消费的帧，buffer 通过 Drop 自动归还 free pool
    /// 返回被清空的帧数
    pub fn reset(&self) -> usize {
        let mut count = 0;
        while self.receiver.try_recv().is_ok() {
            count += 1;
        }
        count
    }

    /// 【Get 端】阻塞读取：给消费端 loop 循环调用
    pub fn ring_get(&self) -> Result<VideoFrame, &'static str> {
        self.receiver.recv().map_err(|_| "Channel closed")
    }

    /// 【Get 端】超时读取：支持指定超时时间（如 500ms），避开 uClibc 的 pthread_cond_timedwait 信号丢失 Bug
    pub fn ring_get_timeout(
        &self,
        timeout: std::time::Duration,
        quit: &std::sync::atomic::AtomicBool,
    ) -> Result<VideoFrame, &'static str> {
        let start = std::time::Instant::now();
        loop {
            if quit.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("Channel closed");
            }
            match self
                .receiver
                .recv_timeout(std::time::Duration::from_millis(200))
            {
                Ok(frame) => return Ok(frame),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    return Err("Channel closed");
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if quit.load(std::sync::atomic::Ordering::Relaxed) {
                        return Err("Channel closed");
                    }
                    if start.elapsed() >= timeout {
                        return Err("Timeout");
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 🌐 全局 VideoFifoChannel 管理器（索引方式：session_id / Call-ID String）
// ---------------------------------------------------------------------------

static GLOBAL_FIFO_MAP: OnceLock<RwLock<HashMap<String, Arc<VideoFifoChannel>>>> = OnceLock::new();

fn get_fifo_map() -> &'static RwLock<HashMap<String, Arc<VideoFifoChannel>>> {
    GLOBAL_FIFO_MAP.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 为指定会话 (session_id / Call-ID) 开辟/创建 FIFO 缓冲区（如果已存在则复用）
pub fn ringmalloc_fifochn(
    session_id: &str,
    init_buf_size: usize,
    n_max: usize,
    max_total_size: usize,
) -> Arc<VideoFifoChannel> {
    let map_lock = get_fifo_map();
    let mut map = map_lock.write().unwrap_or_else(|e| e.into_inner());
    map.entry(session_id.to_string())
        .or_insert_with(|| Arc::new(VideoFifoChannel::new(n_max, init_buf_size, max_total_size)))
        .clone()
}

/// 获取指定会话的 Arc<VideoFifoChannel> 句柄（推流端一次查完保存，实现零锁循环消费）
pub fn get_fifo(session_id: &str) -> Option<Arc<VideoFifoChannel>> {
    let map_lock = get_fifo_map();
    let map = map_lock.read().unwrap_or_else(|e| e.into_inner());
    map.get(session_id).cloned()
}

/// 释放并清理指定会话的 FIFO 缓冲区
pub fn ringfree_fifochn(session_id: &str) {
    let map_lock = get_fifo_map();
    let mut map = map_lock.write().unwrap_or_else(|e| e.into_inner());
    let _ = map.remove(session_id);
}

/// 主动清空指定会话的 FIFO 缓冲区
pub fn ringreset_fifochn(session_id: &str) -> usize {
    if let Some(fifo) = get_fifo(session_id) {
        fifo.reset()
    } else {
        0
    }
}

/// 生产者【写入帧】：根据 session_id 入队数据
pub fn ringput_fifochn(
    session_id: &str,
    data: &[u8],
    is_keyframe: bool,
    timestamp: u64,
    frame_type: i32,
) -> i32 {
    if let Some(fifo) = get_fifo(session_id) {
        fifo.ring_put(data, is_keyframe, timestamp, frame_type) as i32
    } else {
        PutStatus::ChannelNotFound as i32
    }
}

/// 生产者【阻塞/超时写入帧】：根据 session_id 入队数据（带背压流控，用于下载模式）
pub fn ringput_fifochn_timeout(
    session_id: &str,
    data: &[u8],
    is_keyframe: bool,
    timestamp: u64,
    frame_type: i32,
    timeout: std::time::Duration,
    quit: &std::sync::atomic::AtomicBool,
) -> i32 {
    if let Some(fifo) = get_fifo(session_id) {
        fifo.ring_put_timeout(data, is_keyframe, timestamp, frame_type, timeout, quit) as i32
    } else {
        PutStatus::ChannelNotFound as i32
    }
}

/// 消费者【出队读取帧】：根据 session_id 阻塞读取视频帧
pub fn ringget_fifochn(session_id: &str) -> Result<VideoFrame, &'static str> {
    if let Some(fifo) = get_fifo(session_id) {
        fifo.ring_get()
    } else {
        Err("Session FIFO not found")
    }
}

/// 消费者【出队读取帧】：根据 session_id 超时读取视频帧
pub fn ringget_fifochn_timeout(
    session_id: &str,
    timeout: std::time::Duration,
    quit: &std::sync::atomic::AtomicBool,
) -> Result<VideoFrame, &'static str> {
    if let Some(fifo) = get_fifo(session_id) {
        fifo.ring_get_timeout(timeout, quit)
    } else {
        Err("Session FIFO not found")
    }
}
