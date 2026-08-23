// lib.rs - #[macro_use] 必须在其他模块之前声明，否则宏在后续模块中不可见
#[macro_use]
pub mod log;

pub(crate) mod ffi;
pub mod gimbal_ctrl;
pub mod media;
pub mod sip;
pub mod status;

use crate::{sip::sipclient::*, status::sip_status::*};
use num_enum::{IntoPrimitive, TryFromPrimitive};
use std::ffi::c_void;
use std::os::raw::c_char;

/// 国标 GB28181 传输协议类型 (FFI C 语言接口枚举)
#[repr(u32)]
#[derive(Copy, Clone, Debug, IntoPrimitive, TryFromPrimitive)]
pub enum GB28181TransType {
    GB28181TransTypeUDP,
    GB28181TransTypeTCP,
}

/// 国标监控通道配置信息 (FFI C 语言接口结构体)
#[repr(C)]
pub struct ChannelInfoC {
    pub channel_number: u32,
    pub channel_id: *const c_char,
    pub channel_play_port: *const c_char,
    pub channel_playback_port: *const c_char,
    pub name: *const c_char,
    pub manufacturer: *const c_char,
    pub model: *const c_char,
    pub status: *const c_char,
    pub channel_path: *const c_char,
}

/// GB28181 客户端初始化与全局参数配置 (FFI C 语言接口结构体)
#[repr(C)]
pub struct SipParametersC {
    pub sip_server_id: *const c_char,
    pub sip_server_domain: *const c_char,
    pub sip_server_ip: *const c_char,
    pub sip_server_port: i32,
    pub sip_device_ip: *const c_char,
    pub sip_device_port: i32,
    pub sip_device_id: *const c_char,
    pub sip_device_name: *const c_char,
    pub sip_manufacturer: *const c_char,
    pub sip_model: *const c_char,
    pub sip_firmware_version: *const c_char,
    pub sip_username: *const c_char,
    pub sip_device_password: *const c_char,
    pub sip_expires: i32,
    pub sip_keeplive_interval: u32,
    pub is_secure: i32,
    pub trans_type: GB28181TransType,
    pub registerid: i32,
    pub channel_num: u32,
    pub channels: *const ChannelInfoC,
}
fn c_str_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

impl ChannelInfoC {
    /// 从 C 结构体转换为 Rust `ChannelInfo` 结构体
    pub unsafe fn to_rust(&self) -> sip::r#type::ChannelInfo {
        sip::r#type::ChannelInfo {
            channel_number: self.channel_number as u32,
            channel_id: c_str_to_string(self.channel_id),
            channel_play_port: c_str_to_string(self.channel_play_port),
            channel_playback_port: c_str_to_string(self.channel_playback_port),
            name: c_str_to_string(self.name),
            manufacturer: c_str_to_string(self.manufacturer),
            model: c_str_to_string(self.model),
            status: c_str_to_string(self.status),
            channel_path: c_str_to_string(self.channel_path),
        }
    }
}

impl SipParametersC {
    /// 从 C 结构体转换为 Rust `SipParameters` 结构体
    pub unsafe fn to_rust(&self) -> sip::r#type::SipParameters {
        let channel_count = self.channel_num as usize;
        let mut channels = Vec::with_capacity(channel_count);
        if !self.channels.is_null() && channel_count > 0 {
            let channel_slice = unsafe { std::slice::from_raw_parts(self.channels, channel_count) };
            for c in channel_slice {
                channels.push(unsafe { c.to_rust() });
            }
        }

        let trans_type = match self.trans_type {
            GB28181TransType::GB28181TransTypeUDP => {
                sip::r#type::GB28181TransType::GB28181TransTypeUDP
            }
            GB28181TransType::GB28181TransTypeTCP => {
                sip::r#type::GB28181TransType::GB28181TransTypeTCP
            }
        };

        sip::r#type::SipParameters {
            sip_server_id: c_str_to_string(self.sip_server_id),
            sip_server_domain: c_str_to_string(self.sip_server_domain),
            sip_server_ip: c_str_to_string(self.sip_server_ip),
            sip_server_port: self.sip_server_port,
            sip_device_ip: c_str_to_string(self.sip_device_ip),
            sip_device_port: self.sip_device_port,
            sip_device_id: c_str_to_string(self.sip_device_id),
            sip_device_name: c_str_to_string(self.sip_device_name),
            sip_manufacturer: c_str_to_string(self.sip_manufacturer),
            sip_model: c_str_to_string(self.sip_model),
            sip_firmware_version: c_str_to_string(self.sip_firmware_version),
            sip_username: c_str_to_string(self.sip_username),
            sip_device_password: c_str_to_string(self.sip_device_password),
            sip_expires: self.sip_expires,
            sip_keeplive_interval: self.sip_keeplive_interval,
            is_secure: self.is_secure,
            trans_type,
            registerid: 0,
            channel_num: self.channel_num as u32,
            channels,
        }
    }
}

static LAST_ERROR: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn set_last_error(err: String) {
    if let Ok(mut e) = LAST_ERROR.lock() {
        *e = err;
    }
}

/// 获取最后一次 FFI 操作的错误信息 (线程安全，支持跨线程读取)
/// - `buf`: C 侧提供的接收缓冲区指针
/// - `len`: 缓冲区字节长度
/// - 返回值: 写入缓冲区的实际字节长度 (不含 NUL 终止符)
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_get_last_error(buf: *mut c_char, len: usize) -> i32 {
    if buf.is_null() || len == 0 {
        return 0;
    }

    let err = match LAST_ERROR.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => return 0,
    };

    if err.is_empty() {
        unsafe {
            *buf = 0;
        }
        return 0;
    }

    let err_bytes = err.as_bytes();
    let copy_len = std::cmp::min(err_bytes.len(), len - 1);

    unsafe {
        std::ptr::copy_nonoverlapping(err_bytes.as_ptr(), buf as *mut u8, copy_len);
        *buf.add(copy_len) = 0;
    }

    copy_len as i32
}

pub type SipClientHandleC = c_void;

/// 辅助函数：解析 panic payload 消息为字符串
fn panic_message(e: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知 panic 类型".to_string()
    }
}

/// 启动 GB28181 客户端服务
/// - `attr`: 指向 C 语言 SipParametersC 结构体的常量指针
/// - 返回值: 成功返回客户端句柄指针；失败返回 NULL (可通过 gb28181_get_last_error 获取具体失败原因)
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_start(attr: *const SipParametersC) -> *mut SipClientHandleC {
    set_last_error(String::new()); // 先清空，防止幽灵残留

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if attr.is_null() {
            set_last_error("SipParametersC 指针为空 (NULL)".to_string());
            return std::ptr::null_mut();
        }

        let sip_param = unsafe { (*attr).to_rust() };

        let client = match SipClient::new(sip_param) {
            Ok(c) => c,
            Err(e) => {
                set_last_error(format!("创建 SipClient 失败: {}", e));
                return std::ptr::null_mut();
            }
        };

        match start_sip_client_async(client) {
            Ok(handle) => Box::into_raw(Box::new(handle)) as *mut SipClientHandleC,
            Err(e) => {
                set_last_error(format!("启动异步 SIP 服务失败: {}", e));
                std::ptr::null_mut()
            }
        }
    }));

    result.unwrap_or_else(|e| {
        let msg = format!("gb28181_start 内部发生 panic 异常: {}", panic_message(&*e));
        set_last_error(msg.clone());
        loge!("{}", msg);
        std::ptr::null_mut()
    })
}

/// 停止 GB28181 客户端服务
/// - `handle`: 客户端句柄指针 (注意：句柄只能释放一次，调用后 C 侧须将指针置为 NULL)
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_stop(handle: *mut SipClientHandleC) {
    if handle.is_null() {
        return;
    }
    if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut handle = unsafe { Box::from_raw(handle as *mut SipClientHandle) };
        handle.stop();
    })) {
        let err_msg = format!("gb28181_stop 内部发生 panic 异常: {}", panic_message(&*e));
        set_last_error(err_msg.clone());
        loge!("{}", err_msg);
    }
}

/// 查询 SIP 客户端主服务线程是否已退出或终止
/// - `handle`: 客户端句柄指针
/// - 返回值: 1 表示已退出/已终止，0 表示正在正常运行，-1 表示句柄指针为空
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_get_sip_is_quit(handle: *const SipClientHandleC) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handle_ref = unsafe { &*(handle as *const SipClientHandle) };
        if handle_ref.is_quit() { 1 } else { 0 }
    }));
    res.unwrap_or(-1)
}

/// 查询指定通道的推流是否已退出 (is_quit)
/// - `channel_number`: 通道编号 (从 0 开始)
/// - 返回值: 1 表示已退出/未推流，0 表示正在推流中，-1 表示通道不存在或异常
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_get_rtp_is_quit(channel_number: u32) -> i32 {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match status::rtp_status::get_rtp_is_quit(channel_number as usize) {
            Some(true) => 1,
            Some(false) => 0,
            None => -1,
        }
    }));
    res.unwrap_or(-1)
}

/// 查询指定通道的码流 ID (stream_id，0:主码流, 1:子码流)
/// - `channel_number`: 通道编号 (从 0 开始)
/// - 返回值: 成功返回码流 ID (>= 0)，失败或通道不存在返回 -1
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_get_rtp_stream_id(channel_number: u32) -> i32 {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(stream_id) = status::rtp_status::get_rtp_stream_id(channel_number as usize) {
            stream_id as i32
        } else {
            -1
        }
    }));
    res.unwrap_or(-1)
}

/// 音视频媒体编码类型 (FFI C 语言接口枚举)
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GB28181MediaType {
    GB28181MediaTypeH264 = 0,  // H.264 视频
    GB28181MediaTypeH265 = 1,  // H.265 视频
    GB28181MediaTypeAac = 2,   // AAC 音频
    GB28181MediaTypeG711a = 3, // G.711A 音频
    GB28181MediaTypeG711u = 4, // G.711U 音频
    GB28181MediaTypeUnknown = -1,
}

/// C 语言侧向 GB28181 推流缓冲区发送音视频帧数据
/// - `session_id`: 国标会话 ID 或通道编码字符串 (例如 "44030600001310000001")
/// - `data`: 媒体裸流数据指针 (例如 H.264/H.265 NALU 内存首地址)
/// - `data_len`: 字节数据长度
/// - `is_keyframe`: 是否为关键帧 (1: I帧/关键帧, 0: P/B帧)
/// - `timestamp`: 毫秒级时间戳 (PTS/DTS，单位: ms)
/// - `frame_type`: 音视频媒体编码类型 (GB28181MediaType 枚举)
/// - 返回值: 0 表示成功写入缓冲区，-1 表示指针或数据非法/通道不存在，>0 表示队列满/丢帧状态码
#[unsafe(no_mangle)]
pub extern "C" fn gb28181_send_frame(
    session_id: *const c_char,
    data: *const u8,
    data_len: usize,
    is_keyframe: i32,
    timestamp: u64,
    frame_type: GB28181MediaType,
) -> i32 {
    if session_id.is_null() || data.is_null() || data_len == 0 {
        return -1;
    }

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let session = unsafe { std::ffi::CStr::from_ptr(session_id) }.to_string_lossy();
        let slice = unsafe { std::slice::from_raw_parts(data, data_len) };
        media::buffer::ringput_fifochn(
            &session,
            slice,
            is_keyframe != 0,
            timestamp,
            frame_type as i32,
        )
    }));

    res.unwrap_or(-1)
}
