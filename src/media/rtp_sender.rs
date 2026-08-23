use super::{buffer, buffer::MediaType, r#type::*};
use crate::media::buffer::VideoFrame;
use anyhow::Result;
use atomic_float::AtomicF32;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::AtomicI32;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
};
use std::{collections::HashMap, thread};
pub struct RtpManager {
    cmd_rx: Receiver<RtpCommand>,
}

impl RtpManager {
    pub fn new(cmd_rx: Receiver<RtpCommand>) -> Self {
        Self { cmd_rx }
    }
    pub fn start(self) -> Result<thread::JoinHandle<()>> {
        logi!("rtp manager start");

        let handle = std::thread::spawn(move || {
            let mut worker_status_machine: HashMap<String, RtpWorker> = HashMap::new();
            while let Ok(cmd) = self.cmd_rx.recv() {
                match cmd {
                    RtpCommand::Start(cfg) => {
                        // logi!("rtp manager start cfg: {:#?}", cfg);
                        let call_id = cfg.call_id.clone();
                        let channel_id = cfg.channel_id.clone();

                        // 如果是录像模式 (Playback / Download)，针对同通道进行抢占式清理
                        let is_record_mode = matches!(
                            cfg.work_mode,
                            WorkMode::Playback { .. } | WorkMode::Download { .. }
                        );

                        if is_record_mode {
                            let mut old_call_ids = Vec::new();
                            for (existing_call_id, existing_worker) in worker_status_machine.iter()
                            {
                                if existing_worker.config.channel_id == channel_id
                                    && matches!(
                                        existing_worker.config.work_mode,
                                        WorkMode::Playback { .. } | WorkMode::Download { .. }
                                    )
                                {
                                    logw!(
                                        "[Preemption] Channel {} received new Playback/Download request (new Call-ID={}), stopping old record stream (old Call-ID={})",
                                        channel_id,
                                        call_id,
                                        existing_call_id
                                    );
                                    existing_worker.stop();
                                    old_call_ids.push(existing_call_id.clone());
                                }
                            }
                            for old_cid in old_call_ids {
                                worker_status_machine.remove(&old_cid);
                            }
                        }

                        if let Some(existing_worker) = worker_status_machine.get(&call_id) {
                            if existing_worker.is_running() {
                                logw!(
                                    "Session Call-ID {} is currently running (quit=false), skipping duplicate start request",
                                    call_id
                                );
                                continue;
                            } else {
                                logi!(
                                    "Session Call-ID {} existing Worker is in terminated state (quit=true), cleaning up residual worker and restarting",
                                    call_id
                                );
                                if let Some(old_worker) = worker_status_machine.remove(&call_id) {
                                    old_worker.stop();
                                }
                            }
                        }
                        let worker = RtpWorker::new(cfg);

                        worker.run();

                        worker_status_machine.insert(call_id, worker);
                        log_workers_status(&worker_status_machine, "Start");
                    }
                    RtpCommand::Stop(call_id) => {
                        if let Some(worker) = worker_status_machine.remove(&call_id) {
                            logi!("rtp manager stop call_id: {}", call_id);
                            worker.stop();
                            log_workers_status(&worker_status_machine, "Stop");
                        } else {
                            logd!(
                                "rtp manager stop call_id: {} (session already stopped or cleaned)",
                                call_id
                            );
                        }
                    }
                    RtpCommand::Info(call_id, info) => {
                        if let Some(worker) = worker_status_machine.get_mut(&call_id) {
                            logi!("rtp manager update info for call_id: {}", call_id);
                            worker.set_rtpinfo(info);
                        } else {
                            logw!("rtp manager info: call_id {} not found", call_id);
                        }
                        log_workers_status(&worker_status_machine, "Info");
                    }
                    RtpCommand::Quit => {
                        logi!("rtp manager quit");
                        break;
                    }
                };
            }
        });
        Ok(handle)
    }
}

fn log_workers_status(map: &std::collections::HashMap<String, RtpWorker>, trigger: &str) {
    logi!(
        "[RtpManager Status] Event: {} | Active Sessions: {}",
        trigger,
        map.len()
    );
    if map.is_empty() {
        logi!("  └─ (No active sessions)");
    } else {
        for (id, worker) in map.iter() {
            let mode_str = match &worker.config.work_mode {
                WorkMode::Play => "Play".to_string(),
                WorkMode::Playback { file_path, .. } => {
                    format!("Playback({} files)", file_path.len())
                }
                WorkMode::Download { file_path, .. } => {
                    format!("Download({} files)", file_path.len())
                }
            };
            let state_str = if !worker.is_running() {
                "Stopped"
            } else if worker.rtp_info.is_playing.load(Ordering::Relaxed) {
                "Playing"
            } else {
                "Paused"
            };
            let speed = worker.rtp_info.speedup.load(Ordering::Relaxed);
            logi!(
                "  └─ Call-ID: {} | Ch: {} | Mode: {} | State: {} | Speed: {}x",
                id,
                worker.config.channel_id,
                mode_str,
                state_str,
                speed
            );
        }
    }
}
#[derive(Debug)]
pub struct PlayInfo {
    pub quit: AtomicBool,
    pub speedup: AtomicF32,
    pub time_jump: AtomicI32,
    pub is_playing: AtomicBool,
}
impl std::panic::RefUnwindSafe for PlayInfo {}
pub struct RtpWorker {
    config: RtpSessionConfig,
    rtp_info: Arc<PlayInfo>,
    handles: std::sync::Mutex<Vec<thread::JoinHandle<()>>>,
}
impl RtpWorker {
    fn is_quit(&self) -> bool {
        self.rtp_info.quit.load(Ordering::Relaxed)
    }
    fn is_running(&self) -> bool {
        !self.is_quit()
    }
    fn new(config: RtpSessionConfig) -> Self {
        Self {
            config,
            rtp_info: Arc::new(PlayInfo {
                quit: AtomicBool::new(false),
                speedup: AtomicF32::new(1.0_f32),
                time_jump: AtomicI32::new(0),
                is_playing: AtomicBool::new(true),
            }),
            handles: std::sync::Mutex::new(Vec::new()),
        }
    }
    fn set_rtpinfo(&mut self, rtpinfo: RtpInfo) {
        match rtpinfo {
            RtpInfo::PlaybackPause => {
                self.rtp_info.is_playing.store(false, Ordering::Relaxed);
            }
            RtpInfo::PlaybackPlay(time_jump) => {
                self.rtp_info
                    .time_jump
                    .fetch_add(time_jump, Ordering::Relaxed);
                self.rtp_info.is_playing.store(true, Ordering::Relaxed);
            }
            RtpInfo::PlaybackSpeedup(speed) => {
                self.rtp_info.speedup.store(speed, Ordering::Relaxed);
                self.rtp_info.is_playing.store(true, Ordering::Relaxed);
            }
        }
    }
    fn create_socket(config: &RtpSessionConfig) -> Result<RtpSocket> {
        if config.is_tcp {
            if config.is_passive {
                let ip_port = format!("0.0.0.0:{}", config.local_port);
                let listener = TcpListener::bind(ip_port)?;
                logi!(
                    "TCP Passive mode: listening on port {}, waiting for platform connection...",
                    config.local_port
                );
                let (stream, _) = listener.accept()?;
                stream.set_nodelay(true)?;
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
                let sock = socket2::Socket::from(stream);
                let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
                Ok(RtpSocket::Tcp(sock.into()))
            } else {
                let ip_port = format!("{}:{}", config.remote_ip, config.remote_port);
                let remote_addr = ip_port.parse()?;
                logi!("TCP Active mode: connecting to platform {}", remote_addr);
                let stream =
                    TcpStream::connect_timeout(&remote_addr, std::time::Duration::from_secs(5))?;
                stream.set_nodelay(true)?;
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
                let sock = socket2::Socket::from(stream);
                let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
                Ok(RtpSocket::Tcp(sock.into()))
            }
        } else {
            let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            sock.set_reuse_address(true)?;
            let _ = sock.set_send_buffer_size(4 * 1024 * 1024);

            let local_ip_port: std::net::SocketAddr =
                format!("0.0.0.0:{}", config.local_port).parse()?;
            sock.bind(&local_ip_port.into())?;

            let socket: UdpSocket = sock.into();
            let remote_addr = format!("{}:{}", config.remote_ip, config.remote_port).parse()?;
            let rtcp_socket = match UdpSocket::bind(format!("0.0.0.0:{}", config.local_port + 1)) {
                Ok(s) => {
                    let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(200)));
                    Some(s)
                }
                Err(e) => {
                    loge!(
                        "Failed to bind UDP RTCP port {}: {}",
                        config.local_port + 1,
                        e
                    );
                    None
                }
            };
            logi!(
                "UDP mode: local RTP {} RTCP {} target {}",
                config.local_port,
                config.local_port + 1,
                remote_addr
            );
            Ok(RtpSocket::Udp {
                socket,
                rtcp_socket,
                remote_addr,
            })
        }
    }

    fn run(&self) {
        let config = self.config.clone();

        // 1. Try to create Socket, if bind/connect fails exit immediately
        let socket = match RtpWorker::create_socket(&config) {
            Ok(s) => s,
            Err(e) => {
                loge!(
                    "Channel {} failed to bind/connect socket: {}",
                    config.channel_id,
                    e
                );
                if matches!(config.work_mode, WorkMode::Play) {
                    crate::status::set_rtp_status(
                        config.channel_num as usize,
                        config.stream_id,
                        true,
                    );
                }
                return;
            }
        };

        if matches!(config.work_mode, WorkMode::Play) {
            crate::status::set_rtp_status(config.channel_num as usize, config.stream_id, false);
        }

        // 2. FIFO Memory Key: Play uses channel_num string, Playback uses call_id string
        let fifo_key = match &config.work_mode {
            WorkMode::Play => config.channel_num.to_string(),
            _ => config.call_id.clone(),
        };
        let fifo = buffer::ringmalloc_fifochn(&fifo_key, 512 * 1024, 64, 20 * 1024 * 1024);
        let rtp_info = self.rtp_info.clone();
        let producer_handle = match &config.work_mode {
            WorkMode::Play => {
                // 本地模拟读取测试文件 (联调测试时可取消注释):
                // let test_file_name = "./video/2026-07-24T18-22-32.h264";
                // Some(super::video_file_read::start_video_file_test(
                //     vec![test_file_name.to_string()],
                //     fifo.clone(),
                //     rtp_info.clone(),
                //     MediaType::Unknown,
                //     0,
                //     0,
                // ))

                // 生产环境：音视频帧由 C 语言侧调用 gb28181_send_frame() 实时推入 FIFO
                None
            }
            WorkMode::Playback {
                file_path,
                start_time,
                end_time,
            } => {
                let mut files = file_path.clone();
                files.sort_by(|a, b| {
                    let name_a = std::path::Path::new(a).file_name().unwrap_or_default();
                    let name_b = std::path::Path::new(b).file_name().unwrap_or_default();
                    name_a.cmp(name_b)
                });
                logi!(
                    "[Playback] Started file reader thread, {} files total (Time: {} ~ {}), sorted ascending",
                    files.len(),
                    start_time,
                    end_time
                );
                let st = start_time.parse::<i32>().unwrap_or(0);
                let et = end_time.parse::<i32>().unwrap_or(0);
                Some(super::video_file_read::start_video_file_test(
                    files,
                    fifo.clone(),
                    rtp_info.clone(),
                    MediaType::Unknown,
                    st,
                    et,
                ))
            }
            WorkMode::Download { file_path } => {
                let mut files = file_path.clone();
                files.sort_by(|a, b| {
                    let name_a = std::path::Path::new(a).file_name().unwrap_or_default();
                    let name_b = std::path::Path::new(b).file_name().unwrap_or_default();
                    name_a.cmp(name_b)
                });
                logi!(
                    "[Download] Started download file reader thread, {} files total, sorted ascending",
                    files.len()
                );
                Some(super::video_file_read::start_video_file_test(
                    files,
                    fifo.clone(),
                    rtp_info.clone(),
                    MediaType::Unknown,
                    -1,
                    -1,
                ))
            }
        };

        let rtcp_handle = if !config.is_tcp {
            socket
                .try_clone()
                .ok()
                .map(|cloned_socket| start_recv_rtcp(cloned_socket, rtp_info.clone()))
        } else {
            None
        };

        let consumer_handle =
            start_rtp_consumer_play(socket, fifo.clone(), rtp_info.clone(), config.clone());

        if let Ok(mut handles) = self.handles.lock() {
            if let Some(producer) = producer_handle {
                handles.push(producer);
            }
            handles.push(consumer_handle);
            if let Some(rtcp) = rtcp_handle {
                handles.push(rtcp);
            }
        }
        // logi!("rtp worker end");
    }

    fn send_rtp(&self, _data: &[u8]) -> Result<()> {
        Ok(())
    }

    fn stop(&self) {
        // 1. 原子将 quit 置为 true 并判断旧值（实现 stop() 幂等，确保资源回收只被执行一次）
        if self.rtp_info.quit.swap(true, Ordering::Relaxed) {
            return;
        }

        if matches!(self.config.work_mode, WorkMode::Play) {
            crate::status::set_rtp_status(
                self.config.channel_num as usize,
                self.config.stream_id,
                true,
            );
        }

        // 3. 主动清空并释放该会话在全局 Map 中的 FIFO 内存
        let fifo_key = match &self.config.work_mode {
            WorkMode::Play => self.config.channel_num.to_string(),
            _ => self.config.call_id.clone(),
        };
        buffer::ringfree_fifochn(&fifo_key);

        // 4. 等待生产者、消费者和 RTCP 线程优雅 Join 退出，完成状态回收
        if let Ok(mut handles) = self.handles.lock() {
            for handle in handles.drain(..) {
                let _ = handle.join();
            }
        }
        // logi!(
        //     "Channel {} rtp worker resources cleaned up",
        //     self.config.channel_id
        // );
    }
}
impl Drop for RtpWorker {
    fn drop(&mut self) {
        self.stop();
    }
}
fn start_recv_rtcp(mut socket: RtpSocket, rtp_info: Arc<PlayInfo>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        logi!("Started UDP RTCP recv thread");
        while !rtp_info.quit.load(Ordering::Relaxed) {
            if let Err(_) = socket.recv_rtcp() {
                break;
            }
        }
        logi!("Stopped UDP RTCP recv thread");
    })
}
fn start_rtp_consumer_play(
    mut socket: RtpSocket,
    fifo: Arc<buffer::VideoFifoChannel>,
    rtp_info: Arc<PlayInfo>,
    config: RtpSessionConfig,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        logi!(
            "Channel {} connected successfully, starting RTP stream",
            config.channel_id
        );
        let mut seq_num: u16 = 0;
        let mut timeout_count = 0;
        let mut ps_buffer = Vec::with_capacity(256 * 1024);
        while !rtp_info.quit.load(Ordering::Relaxed) {
            match fifo.ring_get_timeout(std::time::Duration::from_secs(5), &rtp_info.quit) {
                Ok(frame) => {
                    timeout_count = 0;
                    if let Err(e) = send_rtp_packet(
                        &mut socket,
                        &frame,
                        &mut seq_num,
                        frame.timestamp.wrapping_mul(90),
                        config.ssrc,
                        &mut ps_buffer,
                    ) {
                        loge!("Failed to send RTP: {}, notifying producer to quit", e);
                        rtp_info.quit.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                Err("Timeout") => {
                    if !rtp_info.is_playing.load(Ordering::Relaxed) {
                        timeout_count = 0;
                        continue;
                    }
                    timeout_count += 1;
                    logw!(
                        "Channel {} Mode:[{:?}] pop frame timeout ({}/30)",
                        config.channel_id,
                        config.work_mode,
                        timeout_count
                    );
                    if timeout_count >= 30 {
                        loge!(
                            "Channel {} 150s continuous no video frame, stopping stream",
                            config.channel_id
                        );
                        rtp_info.quit.store(true, Ordering::Relaxed);
                        break;
                    }
                    continue;
                }
                Err("Channel closed") => {
                    logi!(
                        "Channel {} received stop signal, stopping stream",
                        config.channel_id
                    );
                    rtp_info.quit.store(true, Ordering::Relaxed);
                    break;
                }
                Err(e) => {
                    loge!(
                        "Channel {} recv frame error: {}, notifying producer to quit",
                        config.channel_id,
                        e
                    );
                    rtp_info.quit.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
        rtp_info.quit.store(true, Ordering::Relaxed);
        if matches!(config.work_mode, WorkMode::Play) {
            crate::status::set_rtp_status(config.channel_num as usize, config.stream_id, true);
        }
        let fifo_key = match &config.work_mode {
            WorkMode::Play => config.channel_num.to_string(),
            _ => config.call_id.clone(),
        };
        buffer::ringfree_fifochn(&fifo_key);
        // logi!(
        //     "Channel {} streaming thread exited cleanly, released FIFO memory and socket",
        //     config.channel_id
        // );
    })
}
// ToDo 零拷贝发送

fn send_rtp_packet(
    socket: &mut RtpSocket,
    frame: &VideoFrame,
    seq_num: &mut u16,
    timestamp: u64,
    ssrc: u32,
    ps_buffer: &mut Vec<u8>,
) -> Result<()> {
    ps_buffer.clear();
    let header_capacity = if frame.is_keyframe { 70 } else { 28 };
    ps_buffer.resize(header_capacity, 0);
    let mut ps_offset = 0;
    ps_offset += make_ps_header(&mut ps_buffer[ps_offset..], timestamp) as usize;
    if frame.is_keyframe {
        ps_offset += make_ps_sys_header(&mut ps_buffer[ps_offset..]) as usize;
        ps_offset += make_ps_psm_header(&mut ps_buffer[ps_offset..], frame.media_type()) as usize;
    }
    let _ = make_pes_header(
        &mut ps_buffer[ps_offset..],
        frame.media_type(),
        timestamp,
        frame.buffer.len(),
    );
    ps_buffer.extend_from_slice(&frame.buffer);
    let max_payload_size = 1400 - 12;
    let total_ps_len = ps_buffer.len();
    let mut read_offset = 0;
    let mut rtp_packet = [0u8; 1400];

    while read_offset < total_ps_len {
        let chunk_size = std::cmp::min(max_payload_size, total_ps_len - read_offset);
        let is_last_pack = (read_offset + chunk_size) >= total_ps_len;

        make_rtp_header(
            &mut rtp_packet[0..12],
            is_last_pack,
            *seq_num,
            timestamp,
            ssrc,
        );

        rtp_packet[12..12 + chunk_size]
            .copy_from_slice(&ps_buffer[read_offset..read_offset + chunk_size]);

        let send_len = 12 + chunk_size;
        socket.send_rtp(&rtp_packet[..send_len])?;

        *seq_num = seq_num.wrapping_add(1);
        read_offset += chunk_size;
    }
    Ok(())
}
fn make_ps_header(data: &mut [u8], pts: u64) -> usize {
    if data.len() < 14 {
        loge!(
            "PS header build failed: insufficient length, need 14 bytes, actual {} bytes",
            data.len()
        );
        return 0;
    }
    data[0] = 0x00;
    data[1] = 0x00;
    data[2] = 0x01;
    data[3] = 0xBA;
    data[4] = (0x40 | (((pts >> 30) & 0x07) << 3) | 0x04 | ((pts >> 28) & 0x03)) as u8;
    data[5] = ((pts >> 20) & 0xFF) as u8;
    data[6] = ((((pts >> 15) & 0x1F) << 3) | 0x04 | ((pts >> 13) & 0x03)) as u8;
    data[7] = ((pts >> 5) & 0xFF) as u8;
    data[8] = ((((pts) & 0x1F) << 3) | 0x04 | 0x01) as u8;
    data[9] = 0x01 as u8;
    data[10] = 0x00;
    data[11] = 0x03;
    data[12] = 0xFF;
    data[13] = 0xF8;
    14
}
fn make_ps_sys_header(data: &mut [u8]) -> usize {
    if data.len() < 18 {
        loge!(
            "PS sys header build failed: insufficient length, need 18 bytes, actual {} bytes",
            data.len()
        );
        return 0;
    }
    data[0] = 0x00;
    data[1] = 0x00;
    data[2] = 0x01;
    data[3] = 0xBB;
    data[4] = 0x00;
    data[5] = 0x0C;
    data[6] = 0x81;
    data[7] = 0x86;
    data[8] = 0xA1;
    data[9] = 0x05;
    data[10] = 0xE1;
    data[11] = 0x7F;
    data[12] = 0xE0;
    data[13] = 0xE8;
    data[14] = 0x00;
    data[15] = 0xC0;
    data[16] = 0xC2;
    data[17] = 0x00;
    18
}
fn make_ps_psm_header(data: &mut [u8], frame_type: MediaType) -> usize {
    if data.len() < 24 {
        loge!(
            "PS psm header build failed: insufficient length, need 24 bytes, actual {} bytes",
            data.len()
        );
        return 0;
    }
    data[0] = 0x00;
    data[1] = 0x00;
    data[2] = 0x01;
    data[3] = 0xBC;
    data[4] = 0x00;
    data[5] = 0x12;
    data[6] = 0xC0;
    data[7] = 0x01;
    data[8] = 0x00;
    data[9] = 0x00;
    data[10] = 0x00;
    data[11] = 0x08;
    data[12] = match frame_type {
        MediaType::H265 => 0x24,
        _ => 0x1B,
    };
    data[13] = 0xE0;
    data[14] = 0x00;
    data[15] = 0x00;
    data[16] = match frame_type {
        MediaType::Aac => 0x0F,
        MediaType::G711u => 0x91,
        _ => 0x90,
    };
    data[17] = 0xC0;
    data[18] = 0x00;
    data[19] = 0x00;
    data[20] = 0x00;
    data[21] = 0x00;
    data[22] = 0x00;
    data[23] = 0x00;
    24
}

fn make_pes_header(data: &mut [u8], frame_type: MediaType, pts: u64, payload_len: usize) -> usize {
    if data.len() < 14 {
        loge!(
            "PES header build failed: insufficient length, need 14 bytes, actual {} bytes",
            data.len()
        );
        return 0;
    }
    data[0] = 0x00;
    data[1] = 0x00;
    data[2] = 0x01;
    let is_video = match frame_type {
        MediaType::H265 | MediaType::H264 => true,
        _ => false,
    };
    data[3] = if is_video { 0xE0 } else { 0xC0 };

    if is_video {
        data[4] = 0x00;
        data[5] = 0x00;
    } else {
        let pes_len = (payload_len + 8) as u16;
        data[4] = (pes_len >> 8) as u8;
        data[5] = (pes_len & 0xFF) as u8;
    }
    data[6] = 0x80;
    data[7] = 0x80;
    data[8] = 0x05;
    data[9] = (0x20 | (((pts >> 30) & 0x07) << 1) | 0x01) as u8;
    data[10] = ((pts >> 22) & 0xFF) as u8;
    data[11] = ((((pts >> 15) & 0x7F) << 1) | 0x01) as u8;
    data[12] = ((pts >> 7) & 0xFF) as u8;
    data[13] = ((((pts) & 0x7F) << 1) | 0x01) as u8;

    return 14;
}
fn make_rtp_header(
    data: &mut [u8],
    is_last_pkt: bool,
    sequence: u16,
    timestamp: u64,
    ssrc: u32,
) -> usize {
    if data.len() < 12 {
        loge!(
            "RTP header build failed: insufficient length, need 12 bytes, actual {} bytes",
            data.len()
        );
        return 0;
    }
    data[0] = 0x80 as u8;
    data[1] = if is_last_pkt { 0xE0 } else { 0x60 };
    data[2..=3].copy_from_slice(&sequence.to_be_bytes());
    data[4..=7].copy_from_slice(&(timestamp as u32).to_be_bytes());
    data[8..=11].copy_from_slice(&ssrc.to_be_bytes());
    12
}
