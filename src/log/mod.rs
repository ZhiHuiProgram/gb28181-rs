/// 自定义日志模块
/// 格式：2026-07-29 11:40:39:551 [I]: <sipclient.rs:@166> message
///
/// - LOGI  绿色
/// - LOGD  无色
/// - LOGE  红色  (stderr)
/// - LOGW  黄色
/// - LOGN  紫色
#[warn(unused)]
pub const GREEN: &str = "\x1b[32m";
pub const RED: &str = "\x1b[31m";
pub const YELLOW: &str = "\x1b[33m";
pub const MAGENTA: &str = "\x1b[35m";
pub const RESET: &str = "\x1b[0m";

#[repr(C)]
struct Timeval64 {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct Timeval32 {
    tv_sec: i32,
    tv_usec: i32,
}

/// 当前时间戳，精确到毫秒 (双兼容 64位/32位 uClibc-ng timeval ABI)
pub fn timestamp() -> String {
    let mut tv64 = Timeval64 {
        tv_sec: 0,
        tv_usec: 0,
    };
    unsafe {
        libc::gettimeofday(&raw mut tv64 as *mut libc::timeval, std::ptr::null_mut());
    }
    let (total_secs, ms) = if tv64.tv_usec > 0 && tv64.tv_usec < 1_000_000 {
        (tv64.tv_sec as u64, (tv64.tv_usec / 1000) as u32)
    } else {
        // 如果 tv64 未命中，说明是 32 位 8 字节结构体，按 Timeval32 提取
        let tv32 = unsafe { std::mem::transmute_copy::<Timeval64, Timeval32>(&tv64) };
        let valid_ms = if tv32.tv_usec > 0 && tv32.tv_usec < 1_000_000 {
            (tv32.tv_usec / 1000) as u32
        } else {
            0
        };
        (tv32.tv_sec as u64, valid_ms)
    };

    let (y, mo, d, h, mi, s) = epoch_to_datetime(total_secs + 8 * 3600);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}:{ms:03}")
}

fn is_leap(y: u64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

pub fn epoch_to_datetime(secs: u64) -> (u64, u64, u64, u64, u64, u64) {
    let tod = secs % 86400;
    let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let mut days = secs / 86400;
    let mut year = 1970u64;
    loop {
        let dy = if is_leap(year) { 366 } else { 365 };
        if days < dy {
            break;
        }
        days -= dy;
        year += 1;
    }
    let months: [u64; 12] = [
        31,
        if is_leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u64;
    for m in months {
        if days < m {
            break;
        }
        days -= m;
        month += 1;
    }
    (year, month, days + 1, h, mi, s)
}

pub fn datetime_to_epoch(
    year: u64,
    month: u64,
    day: u64,
    hour: u64,
    minute: u64,
    second: u64,
) -> u64 {
    let mut days = 0u64;
    for y in 1970..year {
        days += if is_leap(y) { 366 } else { 365 };
    }
    let months: [u64; 12] = [
        31,
        if is_leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for m in 1..month {
        days += months[(m - 1) as usize];
    }
    days += day.saturating_sub(1);
    days * 86400 + hour * 3600 + minute * 60 + second
}

/// 从编译器路径中取出文件名：`src/sip/sipclient.rs` → `sipclient.rs`
#[inline]
pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// INFO 绿色
#[macro_export]
macro_rules! logi {
    ($($arg:tt)*) => { println!("{} {}[I]: <{}:@{}> {}{}",
        $crate::log::timestamp(),
        $crate::log::GREEN,
        $crate::log::basename(file!()), line!(),
        format_args!($($arg)*), $crate::log::RESET) };
}

/// DEBUG 无色
#[macro_export]
macro_rules! logd {
    ($($arg:tt)*) => { println!("{} [D]: <{}:@{}> {}",
        $crate::log::timestamp(),
        $crate::log::basename(file!()), line!(),
        format_args!($($arg)*)) };
}

/// ERROR 红色（stderr）
#[macro_export]
macro_rules! loge {
    ($($arg:tt)*) => { eprintln!("{} {}[E]: <{}:@{}> {}{}",
        $crate::log::timestamp(),
        $crate::log::RED,
        $crate::log::basename(file!()), line!(),
        format_args!($($arg)*), $crate::log::RESET) };
}

/// WARN 黄色
#[macro_export]
macro_rules! logw {
    ($($arg:tt)*) => { println!("{} {}[W]: <{}:@{}> {}{}",
        $crate::log::timestamp(),
        $crate::log::YELLOW,
        $crate::log::basename(file!()), line!(),
        format_args!($($arg)*), $crate::log::RESET) };
}

/// NOTIFY 紫色
#[macro_export]
macro_rules! logn {
    ($($arg:tt)*) => { println!("{} {}[N]: <{}:@{}> {}{}",
        $crate::log::timestamp(),
        $crate::log::MAGENTA,
        $crate::log::basename(file!()), line!(),
        format_args!($($arg)*), $crate::log::RESET) };
}
