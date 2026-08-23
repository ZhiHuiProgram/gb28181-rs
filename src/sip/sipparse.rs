use anyhow::{Context, Result};
use encoding_rs::GBK;
use quick_xml::{events::Event, reader::Reader};
use std::path::Path;
use std::{collections::HashMap, ffi::CString};

use nix::dir::{Dir, Type};
use nix::fcntl::OFlag;
use nix::sys::stat::Mode;

use crate::ffi::*;
use crate::media::r#type::RtpInfo;
use crate::sip::r#type::{FileInfo, SipParameters, Statx};

/// 解析 XML 报文，将其转为 HashMap 易于判断 CmdType, SN 等字段
pub fn parse_xml(xml_str: &str) -> HashMap<Vec<u8>, String> {
    let mut reader = Reader::from_str(xml_str);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut hash_map = HashMap::new();
    let mut current_key: Vec<u8> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Err(e) => loge!("body parse error: {:?}", e),
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => {
                current_key = e.name().as_ref().to_vec();
            }
            Ok(Event::Text(e)) => {
                if !current_key.is_empty() {
                    hash_map.insert(
                        std::mem::take(&mut current_key),
                        e.decode().unwrap_or_default().into_owned(),
                    );
                }
            }
            _ => (),
        };
        buf.clear();
    }
    hash_map
}
pub fn parse_playinfo(info_body: &str) -> Result<RtpInfo> {
    if info_body.lines().any(|l| l.trim().starts_with("PAUSE")) {
        return Ok(RtpInfo::PlaybackPause);
    }
    let mut scale: Option<f32> = None;
    let mut range_sec: Option<i32> = None;

    for line in info_body.lines() {
        if let Some((key, val)) = line.trim().split_once(':') {
            let key = key.trim();
            let val = val.trim();
            if key.eq_ignore_ascii_case("Scale") {
                if let Ok(s) = val.parse::<f32>() {
                    scale = Some(s);
                }
            } else if key.eq_ignore_ascii_case("Range") {
                let seek_sec = if val.contains("now") {
                    0
                } else {
                    val.strip_prefix("npt=")
                        .and_then(|s| s.split('-').next())
                        .and_then(|s| s.parse::<f32>().ok())
                        .map(|f| f as i32)
                        .unwrap_or(0)
                };
                range_sec = Some(seek_sec);
            }
        }
    }

    if let Some(s) = scale {
        return Ok(RtpInfo::PlaybackSpeedup(s));
    }
    if let Some(sec) = range_sec {
        return Ok(RtpInfo::PlaybackPlay(sec));
    }
    Ok(RtpInfo::PlaybackPlay(0))
}
pub fn build_catalog_xml(param: &SipParameters, sn: &str) -> String {
    let mut item_list = String::new();
    for channel in &param.channels {
        item_list.push_str(&format!(
            "    <Item>\r\n\
            \x20\x20\x20\x20\x20\x20<DeviceID>{}</DeviceID>\r\n\
            \x20\x20\x20\x20\x20\x20<Name>{}</Name>\r\n\
            \x20\x20\x20\x20\x20\x20<Manufacturer>{}</Manufacturer>\r\n\
            \x20\x20\x20\x20\x20\x20<Model>{}</Model>\r\n\
            \x20\x20\x20\x20\x20\x20<Owner>Owner</Owner>\r\n\
            \x20\x20\x20\x20\x20\x20<CivilCode>CivilCode</CivilCode>\r\n\
            \x20\x20\x20\x20\x20\x20<Block>Block</Block>\r\n\
            \x20\x20\x20\x20\x20\x20<Address>Address</Address>\r\n\
            \x20\x20\x20\x20\x20\x20<Parental>0</Parental>\r\n\
            \x20\x20\x20\x20\x20\x20<ParentID>{}</ParentID>\r\n\
            \x20\x20\x20\x20\x20\x20<SafetyWay>0</SafetyWay>\r\n\
            \x20\x20\x20\x20\x20\x20<RegisterWay>1</RegisterWay>\r\n\
            \x20\x20\x20\x20\x20\x20<Secrecy>0</Secrecy>\r\n\
            \x20\x20\x20\x20\x20\x20<PTZType>1</PTZType>\r\n\
            \x20\x20\x20\x20\x20\x20<Status>{}</Status>\r\n\
            \x20\x20\x20\x20</Item>\r\n",
            channel.channel_id,
            channel.name,
            channel.manufacturer,
            channel.model,
            param.sip_device_id,
            channel.status,
        ));
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"GB2312\" standalone=\"yes\" ?>\r\n\
        <Response>\r\n\
        \x20\x20<CmdType>Catalog</CmdType>\r\n\
        \x20\x20<SN>{}</SN>\r\n\
        \x20\x20<DeviceID>{}</DeviceID>\r\n\
        \x20\x20<SumNum>{}</SumNum>\r\n\
        \x20\x20<DeviceList Num=\"{}\">\r\n\
        {}\
        \x20\x20</DeviceList>\r\n\
        </Response>",
        sn, param.sip_device_id, param.channel_num, param.channel_num, item_list
    )
}
pub fn build_recordinfo_xml(
    param: &SipParameters,
    channel_id: &str,
    sn: &str,
    start_time: &str,
    end_time: &str,
) -> String {
    let channel_info = match param.find_channel(channel_id) {
        Some(channel) => channel,
        None => {
            logw!("Device info not found for ID {}", channel_id);
            return String::new();
        }
    };
    let files_list = search_for_video_files(&channel_info.channel_path, start_time, end_time);
    let mut item_list = String::new();
    for file in &files_list {
        item_list.push_str(&format!(
            "    <Item>\r\n\
            \x20\x20\x20\x20\x20\x20<DeviceID>{}</DeviceID>\r\n\
            \x20\x20\x20\x20\x20\x20<Name>{}</Name>\r\n\
            \x20\x20\x20\x20\x20\x20<FilePath>{}</FilePath>\r\n\
            \x20\x20\x20\x20\x20\x20<StartTime>{}</StartTime>\r\n\
            \x20\x20\x20\x20\x20\x20<EndTime>{}</EndTime>\r\n\
            \x20\x20\x20\x20\x20\x20<Secrecy>0</Secrecy>\r\n\
            \x20\x20\x20\x20\x20\x20<Type>time</Type>\r\n\
            \x20\x20\x20\x20\x20\x20<RecorderID>{}</RecorderID>\r\n\
            \x20\x20\x20\x20</Item>\r\n",
            channel_info.channel_id,
            channel_info.name,
            file.file_name,
            file.start_time,
            file.end_time,
            channel_info.channel_id
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"GB2312\" standalone=\"yes\" ?>\r\n\
        <Response>\r\n\
        \x20\x20<CmdType>RecordInfo</CmdType>\r\n\
        \x20\x20<SN>{}</SN>\r\n\
        \x20\x20<DeviceID>{}</DeviceID>\r\n\
        \x20\x20<Name>{}</Name>\r\n\
        \x20\x20<SumNum>{}</SumNum>\r\n\
        \x20\x20<RecordList Num=\"{}\">\r\n\
        {}\
        \x20\x20</RecordList>\r\n\
        </Response>",
        sn,
        channel_info.channel_id,
        channel_info.name,
        &files_list.len(),
        &files_list.len(),
        item_list
    )
}

#[allow(dead_code)]
pub fn build_devicecontrol_xml(channel_id: &str, sn: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"GB2312\" standalone=\"yes\" ?>\r\n\
        <Response>\r\n\
        \x20\x20<CmdType>DeviceControl</CmdType>\r\n\
        \x20\x20<SN>{}</SN>\r\n\
        \x20\x20<DeviceID>{}</DeviceID>\r\n\
        \x20\x20<Status>OK</Status>\r\n\
        </Response>",
        sn, channel_id
    )
}
pub fn parse_start_time_from_filename(filename: &str) -> String {
    let name_no_ext = filename.split('.').next().unwrap_or(filename);
    if let Some((date_part, time_part)) = name_no_ext.split_once('T') {
        let formatted_time = time_part.replace('-', ":");
        format!("{date_part}T{formatted_time}")
    } else {
        String::new()
    }
}

pub fn get_file_modified_time(path: &Path) -> Option<String> {
    let secs = get_file_modified_sec(path)?;
    // 加上东八区 (+8 小时 = 28800 秒) 格式化为本地可读时间
    let (y, mo, d, h, mi, s) = crate::log::epoch_to_datetime(secs + 8 * 3600);
    Some(format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}"))
}

fn parse_filename_to_epoch(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let name_no_ext = name.split('.').next().unwrap_or(name);
    let (date_part, time_part) = name_no_ext.split_once('T')?;

    let mut date_parts = date_part.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;

    let mut time_parts = time_part.split('-');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let min: i64 = time_parts.next()?.parse().ok()?;
    let sec: i64 = time_parts.next()?.parse().ok()?;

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
    let utc_epoch = local_epoch - 8 * 3600; // 减去东八区 8 小时得出真实 UTC 秒级时间戳
    if utc_epoch > 0 {
        Some(utc_epoch as u64)
    } else {
        None
    }
}

pub fn get_file_modified_sec(path: &Path) -> Option<u64> {
    // 1. 尝试通过配套的 .idx 索引文件大小精确推算录像结束时间（防文件被拷贝/移动导致 mtime 污染）
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let idx_path = parent.join(format!(".{}.idx", file_name));

    if let Ok(st) = nix::sys::stat::stat(&idx_path) {
        let idx_size = st.st_size as u64;
        if idx_size >= 16 {
            if let Some(start_epoch) = parse_filename_to_epoch(path) {
                let duration_sec = idx_size / 16;
                let end_epoch = start_epoch + duration_sec;
                return Some(end_epoch);
            }
        }
    }

    // 2. 若没有 .idx 索引文件或解析失败，降级读取文件系统的修改时间 (stx_mtime)
    let path_str = path.to_str()?;
    let c_path = CString::new(path_str).ok()?;
    let mut stx: Statx = unsafe { std::mem::zeroed() };

    const SYS_STATX: libc::c_long = 397;
    const AT_FDCWD: libc::c_int = -100;
    const STATX_BASIC_STATS: libc::c_uint = 0x0000_07ff;

    let res = unsafe {
        libc::syscall(
            SYS_STATX,
            AT_FDCWD,
            c_path.as_ptr(),
            0,                 // flags
            STATX_BASIC_STATS, // mask
            &mut stx as *mut Statx,
        )
    };

    if res == 0 && stx.stx_mtime.tv_sec > 0 {
        return Some(stx.stx_mtime.tv_sec as u64);
    }

    None
}

pub fn search_for_video_files(dir_path: &str, start_time: &str, end_time: &str) -> Vec<FileInfo> {
    let mut files_info = Vec::new();
    let mut dir = match Dir::open(Path::new(dir_path), OFlag::O_RDONLY, Mode::empty()) {
        Ok(d) => d,
        Err(e) => {
            loge!("nix Dir::open 目录失败 {}: {}", dir_path, e);
            return files_info;
        }
    };

    for entry in dir.iter() {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        // 仅保留普通文件
        if entry.file_type() != Some(Type::File) {
            continue;
        }

        let name_bytes = entry.file_name().to_bytes();
        let file_name = match std::str::from_utf8(name_bytes) {
            Ok(s) => s,
            Err(_) => continue,
        };

        // 过滤视频文件后缀 (.h265 / .h264 / .ps)
        if !file_name.ends_with(".h265")
            && !file_name.ends_with(".h264")
            && !file_name.ends_with(".ps")
        {
            continue;
        }

        // 从文件名解析开始时间 (例如: "2026-05-21T17:53:44")
        let file_start = parse_start_time_from_filename(file_name);
        if file_start.is_empty() {
            continue;
        }

        // 时间范围过滤 (目录检索仅按录像文件的创建/起始时间匹配)
        if file_start.as_str() >= start_time && file_start.as_str() <= end_time {
            let full_path = format!("{dir_path}/{file_name}");
            let file_end =
                get_file_modified_time(Path::new(&full_path)).unwrap_or_else(|| file_start.clone());

            files_info.push(FileInfo {
                file_name: file_name.to_string(),
                start_time: file_start,
                end_time: file_end,
            });
        }
    }

    files_info
}

/// 从文件名 "2026-05-21T17-53-44.h265" 解析出东八区本地时间对应的 UTC 秒数
pub fn parse_timestamp_from_filename(filename: &str) -> Option<u64> {
    let name_no_ext = filename.split('.').next()?;
    let (date_part, time_part) = name_no_ext.split_once('T')?;

    let date_items: Vec<u64> = date_part
        .split('-')
        .filter_map(|s| s.parse().ok())
        .collect();
    let time_items: Vec<u64> = time_part
        .split('-')
        .filter_map(|s| s.parse().ok())
        .collect();

    if date_items.len() == 3 && time_items.len() == 3 {
        let (y, mo, d) = (date_items[0], date_items[1], date_items[2]);
        let (h, mi, s) = (time_items[0], time_items[1], time_items[2]);
        let epoch_local = crate::log::datetime_to_epoch(y, mo, d, h, mi, s);
        return Some(epoch_local.saturating_sub(8 * 3600));
    }
    None
}

/// 根据 Unix 时间戳范围 (start_sec .. end_sec) 搜索并筛选目录下的录像文件，返回完整的绝对/相对路径列表 (Vec<String>)
pub fn search_video_files_by_time_range(
    dir_path: &str,
    start_sec: u64,
    end_sec: u64,
) -> Vec<String> {
    let mut result_paths = Vec::new();
    let mut dir = match Dir::open(Path::new(dir_path), OFlag::O_RDONLY, Mode::empty()) {
        Ok(d) => d,
        Err(e) => {
            loge!("Dir::open 目录失败 {}: {}", dir_path, e);
            return result_paths;
        }
    };

    for entry in dir.iter().filter_map(|e| e.ok()) {
        if entry.file_type() != Some(Type::File) {
            continue;
        }

        let name_bytes = entry.file_name().to_bytes();
        let file_name = match std::str::from_utf8(name_bytes) {
            Ok(s) => s,
            Err(_) => continue,
        };

        if !file_name.ends_with(".h265")
            && !file_name.ends_with(".h264")
            && !file_name.ends_with(".ps")
        {
            continue;
        }

        if let Some(file_start_sec) = parse_timestamp_from_filename(file_name) {
            let full_path = format!("{dir_path}/{file_name}");
            let file_end_sec =
                get_file_modified_sec(Path::new(&full_path)).unwrap_or(file_start_sec);

            // 区间重叠判定：只要 [file_start_sec, file_end_sec] 与 [start_sec, end_sec] 有重叠即可
            if file_start_sec <= end_sec && file_end_sec >= start_sec {
                result_paths.push(full_path);
            }
        }
    }

    result_paths.sort();
    result_paths
}
/// 组装设备信息 (DeviceInfo) 的响应 XML 文本
pub fn build_deviceinfo_xml(param: &SipParameters, sn: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"GB2312\" standalone=\"yes\" ?>\r\n\
        <Response>\r\n\
        \x20\x20<CmdType>DeviceInfo</CmdType>\r\n\
        \x20\x20<SN>{}</SN>\r\n\
        \x20\x20<DeviceID>{}</DeviceID>\r\n\
        \x20\x20<DeviceName>{}</DeviceName>\r\n\
        \x20\x20<Result>OK</Result>\r\n\
        \x20\x20<Manufacturer>{}</Manufacturer>\r\n\
        \x20\x20<Model>{}</Model>\r\n\
        \x20\x20<Firmware>{}</Firmware>\r\n\
        \x20\x20<Channel>{}</Channel>\r\n\
        </Response>",
        sn,
        param.sip_device_id,
        param.sip_device_name,
        param.sip_manufacturer,
        param.sip_model,
        param.sip_firmware_version,
        param.channel_num,
    )
}

/// 组装设备状态 (DeviceStatus) 的响应 XML 文本
pub fn build_devicestatus_xml(param: &SipParameters, sn: &str) -> String {
    let device_time = get_current_device_time();
    format!(
        "<?xml version=\"1.0\" encoding=\"GB2312\" standalone=\"yes\" ?>\r\n\
        <Response>\r\n\
        \x20\x20<CmdType>DeviceStatus</CmdType>\r\n\
        \x20\x20<SN>{}</SN>\r\n\
        \x20\x20<DeviceID>{}</DeviceID>\r\n\
        \x20\x20<Result>OK</Result>\r\n\
        \x20\x20<Online>ONLINE</Online>\r\n\
        \x20\x20<Status>OK</Status>\r\n\
        \x20\x20<Reason>OK</Reason>\r\n\
        \x20\x20<Encode>ON</Encode>\r\n\
        \x20\x20<Record>OFF</Record>\r\n\
        \x20\x20<DeviceTime>{}</DeviceTime>\r\n\
        \x20\x20<Alarmstatus Num=\"0\"></Alarmstatus>\r\n\
        </Response>",
        sn, param.sip_device_id, device_time,
    )
}

/// 安全地从 eXosip_event 中提取目标通道 ID / 用户名 (to -> url -> username)
pub fn get_req_username(event: *mut eXosip_event) -> String {
    unsafe {
        if event.is_null() {
            return String::new();
        }
        let req = if !(*event).request.is_null() {
            (*event).request
        } else if !(*event).ack.is_null() {
            (*event).ack
        } else {
            return String::new();
        };
        if (*req).to.is_null() || (*(*req).to).url.is_null() {
            return String::new();
        }
        to_rstr((*(*(*req).to).url).username)
    }
}

/// 安全地从 eXosip_event 中提取 SIP Call-ID 唯一标识
pub fn get_req_callid(event: *mut eXosip_event) -> String {
    unsafe {
        if event.is_null() {
            return String::new();
        }
        let req = if !(*event).request.is_null() {
            (*event).request
        } else if !(*event).response.is_null() {
            (*event).response
        } else if !(*event).ack.is_null() {
            (*event).ack
        } else {
            return String::new();
        };
        if (*req).call_id.is_null() || (*(*req).call_id).number.is_null() {
            return String::new();
        }
        let number = to_rstr((*(*req).call_id).number);
        if !(*(*req).call_id).host.is_null() {
            let host = to_rstr((*(*req).call_id).host);
            format!("{}@{}", number, host)
        } else {
            number
        }
    }
}

/// 格式化获取 SIP 事件日志描述字符串
pub fn get_sip_event_string(event: *mut eXosip_event, logmsg: &str) -> String {
    unsafe {
        if event.is_null() {
            return format!("{}:SIP Event:null event", logmsg);
        }
        let req_method = if !(*event).request.is_null() {
            to_rstr((*(*event).request).sip_method)
        } else {
            String::from("NONE")
        };
        let res_code = if !(*event).response.is_null() {
            (*(*event).response).status_code
        } else {
            0
        };
        format!(
            "{}:SIP Event:request:{}, response:{}",
            logmsg, req_method, res_code
        )
    }
}

pub fn print_sip_msg(msg: *mut osip_message_t, logmsg: &str) -> Result<()> {
    if msg.is_null() {
        logw!("{}: SIP message pointer is null", logmsg);
        return Ok(());
    }
    let mut msg_str = std::ptr::null_mut();
    let mut msg_len: usize = 0;
    unsafe {
        osip_message_to_str(msg, &mut msg_str, &mut msg_len);
        if !msg_str.is_null() {
            let bytes = std::slice::from_raw_parts(msg_str as *const u8, msg_len);
            let msg_string = gbk_to_string(bytes);
            logi!("{}:SIP Message:\n{}", logmsg, msg_string);
            libc::free(msg_str as *mut libc::c_void);
        } else {
            logw!("{}: osip_message_to_str failed (null)", logmsg);
        }
    }
    Ok(())
}

pub fn to_cstr(s: &str, err_msg: &str) -> Result<CString> {
    CString::new(s).with_context(|| format!("{} trans", err_msg))
}

pub fn to_rstr(ptr: *const libc::c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let bytes = std::ffi::CStr::from_ptr(ptr).to_bytes();
        gbk_to_string(bytes)
    }
}

/// 将 UTF-8 字符串编码为 GBK 格式的 CString（带 \0 结束符）
pub fn to_gbk_cstr(s: &str, err_msg: &str) -> Result<CString> {
    let (cow, _, _) = GBK.encode(s);
    CString::new(cow.as_ref()).with_context(|| format!("{} gbk cstring trans error", err_msg))
}

/// 将 UTF-8 字符串编码为 GBK 格式的字节数组 Vec<u8>
pub fn to_gbk_bytes(s: &str) -> Vec<u8> {
    let (cow, _, _) = GBK.encode(s);
    cow.into_owned()
}

/// 将接收到的 GBK 编码字节数组解码为 Rust UTF-8 String
pub fn gbk_to_string(bytes: &[u8]) -> String {
    let (cow, _, _) = GBK.decode(bytes);
    cow.into_owned()
}

/// 获取当前系统的 ISO 8601 时间字符串 (格式如: 2026-07-31T18:04:38)
pub fn get_current_device_time() -> String {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&t, &mut tm).is_null() {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec
            )
        } else {
            String::from("2026-07-31T18:00:00")
        }
    }
}
