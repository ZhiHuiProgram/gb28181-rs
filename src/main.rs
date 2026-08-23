// 模块统一在 lib.rs 里声明，main.rs 直接使用库的公共接口
use anyhow::Result;
use gb28181_rs::sip;
use gb28181_rs::status::rtp_status::*;
use gb28181_rs::status::start_sip_client_async;
use gb28181_rs::{loge, logi};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

static STABLE_RSS: AtomicUsize = AtomicUsize::new(0);

fn print_process_mem(loop_count: usize, stage: &str) {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let mut rss_kb = 0;
        let mut data_kb = 0;
        for line in status.lines() {
            if line.starts_with("VmRSS:") {
                if let Some(val) = line.split_whitespace().nth(1) {
                    rss_kb = val.parse().unwrap_or(0);
                }
            } else if line.starts_with("VmData:") {
                if let Some(val) = line.split_whitespace().nth(1) {
                    data_kb = val.parse().unwrap_or(0);
                }
            }
        }
        if loop_count == 10 && stage == "After Stop" {
            STABLE_RSS.store(rss_kb, Ordering::Relaxed);
        }
        let baseline = STABLE_RSS.load(Ordering::Relaxed);
        let diff = if baseline > 0 {
            format!(
                " | (Delta from Loop 10: {:+} kB)",
                rss_kb as isize - baseline as isize
            )
        } else {
            String::new()
        };

        logi!(
            "[Loop #{}] [{}] Process Mem -> VmRSS: {:>5} kB, VmData: {:>5} kB{}",
            loop_count,
            stage,
            rss_kb,
            data_kb,
            diff
        );
    }
}

fn main() -> Result<()> {
    std::panic::set_hook(Box::new(|info| {
        loge!("[Global Panic Caught] {}", info);
    }));

    let mut loop_count = 0;

    logi!("\n===============================================");
    logi!("[Loop Start] Testing iteration #{}", loop_count);
    logi!("===============================================");
    print_process_mem(loop_count, "Before New");

    let args: Vec<String> = std::env::args().collect();
    let device_ip = if args.len() > 1 {
        args[1].clone()
    } else {
        String::from("192.168.30.215")
    };

    let mut sip_param = sip::r#type::SipParameters {
        sip_server_id: String::from("44010200492504240018"),
        sip_server_domain: String::from("4401020049"),
        sip_server_ip: String::from("219.134.62.202"), //192.168.30.171
        sip_server_port: 15060,
        sip_device_ip: device_ip,
        sip_device_port: 6000,
        sip_device_id: String::from("44010200492607240000"), //44010200492505200000
        sip_device_name: String::from("a612"),
        sip_firmware_version: String::from("V1"),
        sip_manufacturer: String::from("hhd"),
        sip_model: String::from("a612"),
        sip_username: String::from("rs-test"),
        sip_device_password: String::from("admin123"),
        sip_expires: 900,
        sip_keeplive_interval: 60,
        is_secure: 0,
        trans_type: sip::r#type::GB28181TransType::GB28181TransTypeUDP,
        registerid: 0,
        channel_num: 2,
        channels: vec![],
    };
    for i in 0..sip_param.channel_num {
        let channel = sip::r#type::ChannelInfo {
            channel_number: i,
            channel_id: format!("4403060000131000000{}", i + 1),
            channel_play_port: format!("{}", 6010 + i * 2),
            channel_playback_port: format!("{}", 6110 + i * 2),
            name: format!("测试摄像机{}", i + 1),
            manufacturer: String::from("hikvison"),
            model: String::from("cam"),
            status: String::from("ON"),
            channel_path: format!("/data/record/video_device_{}/", i),
        };
        sip_param.channels.push(channel);
    }

    let sipclient = sip::sipclient::SipClient::new(sip_param)?;

    // 使用 handle 异步模式启动 (内部 client.run() 会自动执行首次注册与事件循环)
    let _handle = start_sip_client_async(sipclient)?;
    logi!(
        "[Loop #{}] SipClient started in handle mode, running for 2 seconds...",
        loop_count
    );
    // sipclient.run();
    loop {
        loop_count += 1;

        thread::sleep(Duration::from_secs(2));
        logi!("get_rtp_status(0):{:?}", get_rtp_status(0));
        // logi!("[Loop #{}] Stopping SipClient via handle...", loop_count);
        // handle.stop();
        // logi!(
        //     "[Loop #{}] SipClient stopped cleanly. Waiting 1 second before next loop...",
        //     loop_count
        // );

        // print_process_mem(loop_count, "After Stop");
        thread::sleep(Duration::from_secs(1));
        logi!("get_rtp_status(1):{:?}", get_rtp_status(1));
    }
}
