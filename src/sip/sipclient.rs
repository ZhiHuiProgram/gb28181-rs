#![allow(non_upper_case_globals)]

use super::{sipparse::*, r#type::*};
use crate::gimbal_ctrl::ptz_ctrl;
use crate::media::{rtp_sender::RtpManager, r#type::*};
use crate::{
    ffi::*,
    sip::r#type::GB28181TransType::{GB28181TransTypeTCP, GB28181TransTypeUDP},
};
use anyhow::{Ok, Result, anyhow};
use libc::{AF_INET, IPPROTO_TCP, IPPROTO_UDP};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
        mpsc::Sender,
    },
};
pub struct SipClient {
    e_xosip: *mut eXosip_t,
    sip_parameters: SipParameters,
    is_quit: Arc<AtomicBool>,
    heartbeat_sn: u32,
    cmd_tx: Sender<RtpCommand>,
    pending_rtp_configs: HashMap<String, RtpSessionConfig>,
    rtp_manager_handle: Option<std::thread::JoinHandle<()>>,
}

unsafe impl Send for SipClient {}

/// eXosip RAII 互斥锁守护结构体，确保离开作用域时自动调用 eXosip_unlock
struct EXosipGuard(*mut eXosip_t);

impl EXosipGuard {
    #[inline]
    fn new(ctx: *mut eXosip_t) -> Self {
        unsafe {
            if !ctx.is_null() {
                eXosip_lock(ctx);
            }
        }
        Self(ctx)
    }
}

impl Drop for EXosipGuard {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                eXosip_unlock(self.0);
            }
        }
    }
}

impl SipClient {
    /// 获取 eXosip 互斥锁 Guard
    #[inline]
    fn lock(&self) -> EXosipGuard {
        EXosipGuard::new(self.e_xosip)
    }

    pub fn new(sip_parameters: SipParameters) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let rtpmanager = RtpManager::new(rx);
        let rtp_manager_handle = rtpmanager.start()?;
        unsafe {
            let e_xosip = eXosip_malloc();
            if e_xosip.is_null() {
                return Err(anyhow!("eXosip_malloc failed"));
            };
            if eXosip_init(e_xosip) != 0 {
                return Err(anyhow!("exosip init error"));
            }
            let client = Self {
                e_xosip,
                sip_parameters,
                is_quit: Arc::new(AtomicBool::new(false)),
                heartbeat_sn: 0,
                cmd_tx: tx,
                pending_rtp_configs: HashMap::new(),
                rtp_manager_handle: Some(rtp_manager_handle),
            };
            // logi!(
            //     "[SipClient::new] sip_parameters = {:#?}",
            //     client.sip_parameters
            // );
            client.init()?;
            return Ok(client);
        };
    }

    /// 获取 is_quit 原子信号量的 Arc 引用
    pub fn get_quit_signal(&self) -> Arc<AtomicBool> {
        self.is_quit.clone()
    }

    pub fn init(&self) -> Result<i32> {
        let s_trans_type = match self.sip_parameters.trans_type {
            GB28181TransTypeTCP => IPPROTO_TCP,
            GB28181TransTypeUDP => IPPROTO_UDP,
        };
        // 绑定具体设备 IP，让 eXosip 正确填写 Via 头
        let local_ip = to_cstr(&self.sip_parameters.sip_device_ip, "sip_device_ip")?;
        logi!(
            "[SipClient::init] eXosip_listen_addr: ip={} port={}",
            self.sip_parameters.sip_device_ip,
            self.sip_parameters.sip_device_port
        );
        let _guard = self.lock();
        // ToDo 加密规则
        //eXosip_listen_addr(self.e_xosip,s_trans_type,local_ip.as_ptr(),self.sip_parameters.sip_device_port,
        // AF_INET,self.sip_parameters.is_secure);
        unsafe {
            let ret = eXosip_listen_addr(
                self.e_xosip,
                s_trans_type,
                local_ip.as_ptr(),
                self.sip_parameters.sip_device_port,
                AF_INET,
                0,
            );
            if ret != 0 {
                return Err(anyhow!("eXosip_listen_addr error {}", ret));
            }
            Ok(ret as i32)
        }
    }
    pub fn register(&mut self) -> Result<i32> {
        // CString 必须绑定到具名变量，确保它在 FFI 调用期间保持存活
        let sip_username = to_cstr(self.sip_parameters.sip_username.as_str(), "sip_username")?;
        let sip_device_id = to_cstr(self.sip_parameters.sip_device_id.as_str(), "sip_device_id")?;
        let sip_device_password = to_cstr(
            self.sip_parameters.sip_device_password.as_str(),
            "sip_device_password",
        )?;
        let mut msg: *mut osip_message_t = std::ptr::null_mut();
        let form = format!(
            "sip:{}@{}",
            self.sip_parameters.sip_device_id, self.sip_parameters.sip_server_domain,
        );
        let proxy = format!(
            "sip:{}:{}",
            self.sip_parameters.sip_server_ip, self.sip_parameters.sip_server_port
        );
        let contact = format!(
            "sip:{}@{}:{}",
            self.sip_parameters.sip_device_id,
            self.sip_parameters.sip_device_ip,
            self.sip_parameters.sip_device_port
        );
        // 同样必须具名绑定，不能在参数列表里链式调用 .as_ptr()
        let c_form = to_cstr(&form, "form")?;
        let c_proxy = to_cstr(&proxy, "proxy")?;
        let c_contact = to_cstr(&contact, "contact")?;
        let _guard = self.lock();
        unsafe {
            let mut ret = eXosip_add_authentication_info(
                self.e_xosip,
                sip_username.as_ptr(),
                sip_device_id.as_ptr(),
                sip_device_password.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            );
            if ret != 0 {
                return Err(anyhow!("eXosip_add_authentication_info error"));
            }

            if self.sip_parameters.registerid > 0 {
                let ret = eXosip_register_build_register(
                    self.e_xosip,
                    self.sip_parameters.registerid,
                    self.sip_parameters.sip_expires,
                    &mut msg,
                );
                if ret != 0 {
                    self.sip_parameters.registerid = 0;
                    return Err(anyhow!("eXosip_register_build_register error"));
                }
            } else {
                self.sip_parameters.registerid = eXosip_register_build_initial_register(
                    self.e_xosip,
                    c_form.as_ptr(),
                    c_proxy.as_ptr(),
                    c_contact.as_ptr(),
                    self.sip_parameters.sip_expires,
                    &mut msg,
                );

                if self.sip_parameters.registerid <= 0 {
                    return Err(anyhow!("eXosip_register_build_initial_register error"));
                }
            }
            // print_sip_msg(msg, "register")?;
            ret = eXosip_register_send_register(self.e_xosip, self.sip_parameters.registerid, msg);
            if ret != 0 {
                return Err(anyhow!("eXosip_register_send_register error"));
            }
            Ok(ret as i32)
        }
    }
    pub fn run(&mut self) {
        self.is_quit.store(false, Ordering::Relaxed);

        if let Err(e) = self.register() {
            loge!("initial register failed: {}", e);
        }

        let mut hb_diff = std::time::Instant::now();
        let mut reg_diff = std::time::Instant::now();
        let hb_frequency =
            std::time::Duration::from_secs(self.sip_parameters.sip_keeplive_interval as u64);
        let expire_time =
            std::time::Duration::from_secs((self.sip_parameters.sip_expires as u64) * 2 / 3);
        while !self.is_quit.load(Ordering::Relaxed) {
            unsafe {
                if hb_diff.elapsed() > hb_frequency {
                    if let Err(e) = self.send_keepalive() {
                        loge!("send keepalive failed: {}", e);
                    }
                    hb_diff = std::time::Instant::now();
                } else if reg_diff.elapsed() > expire_time {
                    if let Err(e) = self.register() {
                        loge!("register failed: {}", e);
                    }
                    reg_diff = std::time::Instant::now();
                }
                let exosip_event = eXosip_event_wait(self.e_xosip, 0, 200);
                {
                    let _guard = self.lock();
                    eXosip_automatic_action(self.e_xosip); // 每次都调，必须加锁
                }
                if exosip_event.is_null() {
                    continue;
                }
                if let Err(e) = self.parse_exosip_event(exosip_event) {
                    loge!("{}", e);
                };

                let _guard = self.lock();
                eXosip_event_free(exosip_event);
            }
        }
    }
    pub fn exit(&mut self) {
        self.is_quit.store(true, Ordering::Relaxed);
        unsafe {
            if !self.e_xosip.is_null() {
                // eXosip_register_remove 需要持锁调用
                {
                    let _guard = self.lock();
                    if self.sip_parameters.registerid > 0 {
                        let _ =
                            eXosip_register_remove(self.e_xosip, self.sip_parameters.registerid);
                        self.sip_parameters.registerid = 0;
                    }
                } // ← 锁在这里释放，eXosip_quit 必须在锁外调用！
                eXosip_quit(self.e_xosip);
                libc::free(self.e_xosip as *mut libc::c_void);
                self.e_xosip = std::ptr::null_mut();
            }
        }
        let _ = self.cmd_tx.send(RtpCommand::Quit);
        if let Some(handle) = self.rtp_manager_handle.take() {
            let _ = handle.join();
        }
        logi!("SIP client stopped successfully");
    }
}
impl Drop for SipClient {
    fn drop(&mut self) {
        self.exit();
    }
}
impl SipClient {
    fn send_keepalive(&mut self) -> Result<()> {
        let hb_xml = format!(
            "<?xml version=\"1.0\" encoding=\"GB2312\" standalone=\"yes\" ?>\r\n\
            <Notify>\r\n\
            \x20\x20<CmdType>Keepalive</CmdType>\r\n\
            \x20\x20<SN>{}</SN>\r\n\
            \x20\x20<DeviceID>{}</DeviceID>\r\n\
            \x20\x20<Status>OK</Status>\r\n\
            </Notify>",
            self.heartbeat_sn, self.sip_parameters.sip_device_id
        );
        self.event_xml_answer(&hb_xml)?;
        self.heartbeat_sn += 1;

        Ok(())
    }
    fn parse_exosip_event(&mut self, exosip_event: *mut eXosip_event) -> Result<()> {
        unsafe {
            let type_ = (*exosip_event).type_;
            match type_ {
                eXosip_event_type_EXOSIP_REGISTRATION_SUCCESS => {
                    logd!(
                        "{}",
                        get_sip_event_string(exosip_event, "recv parse:event registration success",)
                    );
                }
                eXosip_event_type_EXOSIP_REGISTRATION_FAILURE => {
                    logw!(
                        "{}",
                        get_sip_event_string(exosip_event, "recv parse:event registration failure",)
                    );
                }
                eXosip_event_type_EXOSIP_CALL_INVITE => {
                    print_sip_msg((*exosip_event).request, "recv parse:event call invite")?;
                    self.call_invite_response(exosip_event)?;
                }
                eXosip_event_type_EXOSIP_CALL_ACK => {
                    print_sip_msg((*exosip_event).ack, "recv parse:event ack")?;
                    let call_id = get_req_callid(exosip_event);
                    if let Some(cfg) = self.pending_rtp_configs.remove(&call_id) {
                        self.cmd_tx.send(RtpCommand::Start(cfg))?;
                    } else {
                        loge!("no rtp config found for call id: {}", call_id);
                    }
                }
                eXosip_event_type_EXOSIP_CALL_MESSAGE_NEW => {
                    print_sip_msg((*exosip_event).request, "recv parse:event call message new")?;
                    self.sip_event_call_message_new_request(exosip_event)?;
                }
                eXosip_event_type_EXOSIP_CALL_CLOSED => {
                    logd!(
                        "{}",
                        get_sip_event_string(exosip_event, "recv parse:event call closed",)
                    );
                    let call_id = get_req_callid(exosip_event);
                    if let Err(e) = self.cmd_tx.send(RtpCommand::Stop(call_id)) {
                        logd!("send RtpCommand::Stop failed: {}", e);
                    }
                }
                eXosip_event_type_EXOSIP_CALL_RELEASED => {
                    logd!(
                        "{}",
                        get_sip_event_string(exosip_event, "recv parse:event call released",)
                    );
                }
                eXosip_event_type_EXOSIP_MESSAGE_NEW => {
                    self.sip_event_message_new_request(exosip_event)?;
                    print_sip_msg((*exosip_event).request, "recv parse:event message new")?;
                }
                eXosip_event_type_EXOSIP_MESSAGE_ANSWERED => {
                    let status_code = if !(*exosip_event).response.is_null() {
                        (*(*exosip_event).response).status_code
                    } else {
                        0
                    };
                    if status_code != 200 {
                        loge!("MESSAGE received non-200 status code: {}", status_code);
                        print_sip_msg(
                            (*exosip_event).response,
                            "recv parse:event message answered error",
                        )?;
                    } else {
                        logd!(
                            "{}",
                            get_sip_event_string(
                                exosip_event,
                                "recv parse:event message answered ok",
                            )
                        );
                    }
                }
                eXosip_event_type_EXOSIP_MESSAGE_REQUESTFAILURE => {
                    print_sip_msg(
                        (*exosip_event).request,
                        "recv parse:event message request failure",
                    )?;
                    if let Err(e) = self.register() {
                        loge!("re-register failed: {}", e);
                    }
                }
                eXosip_event_type_EXOSIP_IN_SUBSCRIPTION_NEW => {
                    print_sip_msg(
                        (*exosip_event).request,
                        "recv parse:event in subscription new",
                    )?;
                }
                other => loge!("Unknown event: {other}"),
            }
        }
        Ok(())
    }
    fn sip_event_call_message_new_request(&self, event: *mut eXosip_event) -> Result<()> {
        unsafe {
            let msg = (*event).request;
            if msg.is_null() {
                self.event_call_answer(event, 400)?;
                return Ok(());
            }
            let sip_method = to_rstr((*msg).sip_method);
            match sip_method.as_str() {
                "INFO" => {
                    let mut sip_body: *mut osip_body_t = std::ptr::null_mut();

                    osip_message_get_body(msg, 0, &mut sip_body);
                    if sip_body.is_null() || (*sip_body).body.is_null() {
                        loge!("INVITE body is null");
                        self.event_call_answer(event, 400)?;
                        return Err(anyhow::anyhow!("invite body is null"));
                    }
                    let sip_body = to_rstr((*sip_body).body);
                    let info = parse_playinfo(&sip_body)?;
                    let call_id = get_req_callid(event);
                    self.cmd_tx.send(RtpCommand::Info(call_id, info))?;

                    self.event_call_answer(event, 200)?;
                }
                "BYE" => {
                    let call_id = get_req_callid(event);
                    // logi!("Received in-dialog BYE request: Call-ID={}", call_id);
                    self.cmd_tx.send(RtpCommand::Stop(call_id))?;
                }
                _ => {
                    self.event_call_answer(event, 200)?;
                }
            }
        }
        Ok(())
    }
    fn sip_event_message_new_request(&self, event: *mut eXosip_event) -> Result<()> {
        unsafe {
            let msg = (*event).request;
            if msg.is_null() {
                loge!("MESSAGE request is null");
                self.event_msg_answer(event, 400)?;
                return Err(anyhow::anyhow!("message request is null"));
            }
            let sip_method = to_rstr((*msg).sip_method);
            if sip_method == "BYE" {
                let call_id = get_req_callid(event);
                logi!(
                    "Received BYE request to stop playback, Call-ID: {}",
                    call_id
                );
                if let Err(e) = self.cmd_tx.send(RtpCommand::Stop(call_id)) {
                    logd!("send RtpCommand::Stop failed: {}", e);
                }
                self.event_msg_answer(event, 200)?;
                return Ok(());
            }
            let mut sip_body: *mut osip_body_t = std::ptr::null_mut();
            osip_message_get_body(msg, 0, &mut sip_body);
            if sip_body.is_null() || (*sip_body).body.is_null() {
                loge!("MESSAGE body is null");
                self.event_msg_answer(event, 400)?;
                return Err(anyhow::anyhow!("message body is null"));
            }
            let xml_str = parse_xml(&to_rstr((*sip_body).body));
            let _device_id = xml_str
                .get(b"DeviceID".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");
            let sn = xml_str
                .get(b"SN".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");
            let cmdtype = xml_str
                .get(b"CmdType".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");
            let record_start_time = xml_str
                .get(b"StartTime".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");
            let record_end_time = xml_str
                .get(b"EndTime".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");
            let channel_id = xml_str
                .get(b"DeviceID".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");
            let ctrl_priority = xml_str
                .get(b"ControlPriority".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("0");
            let ptzcmd = xml_str
                .get(b"PTZCmd".as_slice())
                .map(|s| s.as_str())
                .unwrap_or("");

            match cmdtype {
                "Catalog" => {
                    self.event_msg_answer(event, 200)?;
                    self.event_msg_catalog_response(sn)?;
                }
                "DeviceInfo" => {
                    self.event_msg_answer(event, 200)?;
                    self.event_msg_deviceinfo_response(sn)?;
                }
                "DeviceStatus" => {
                    self.event_msg_answer(event, 200)?;
                    self.event_msg_devicestatus_response(sn)?;
                }
                "RecordInfo" => {
                    self.event_msg_answer(event, 200)?;
                    self.event_msg_recordinfo_response(
                        channel_id,
                        sn,
                        record_start_time,
                        record_end_time,
                    )?;
                }
                "ConfigDownload" => {
                    self.event_msg_answer(event, 200)?;
                }
                "DeviceControl" => {
                    self.event_msg_answer(event, 200)?;
                    ptz_ctrl(ptzcmd, ctrl_priority);
                }
                _ => {
                    loge!("Received unknown DeviceControl request: {}", cmdtype);
                    self.event_msg_answer(event, 200)?;
                }
            };
        }

        Ok(())
    }
    fn call_invite_response(&mut self, event: *mut eXosip_event) -> Result<()> {
        self.event_call_answer(event, 100)?;
        unsafe {
            let msg = (*event).request;
            if msg.is_null() {
                loge!("INVITE request is null");
                self.event_call_answer(event, 400)?;
                return Err(anyhow::anyhow!("invite request is null"));
            }
            let mut sip_body: *mut osip_body_t = std::ptr::null_mut();

            osip_message_get_body(msg, 0, &mut sip_body);
            if sip_body.is_null() || (*sip_body).body.is_null() {
                loge!("INVITE body is null");
                self.event_call_answer(event, 400)?;
                return Err(anyhow::anyhow!("invite body is null"));
            }
            let sip_body = to_rstr((*sip_body).body);
            let sdp_raw = Gb28181Sdp::parse(&sip_body)?;
            let req_user = get_req_username(event);

            let (setup_line, connection_line) = if sdp_raw.is_tcp {
                match sdp_raw.is_setup_active {
                    // 平台是 active (平台主动连设备) -> 设备回应 passive
                    Some(true) => ("a=setup:passive\r\n", "a=connection:new\r\n"),
                    // 平台是 passive (平台被动监听) -> 设备回应 active
                    _ => ("a=setup:active\r\n", "a=connection:new\r\n"),
                }
            } else {
                // UDP 模式无需 setup 和 connection
                ("", "")
            };
            let channel = self
                .sip_parameters
                .find_channel(&req_user)
                .ok_or_else(|| anyhow!("get channel"))?;
            let stream_line = match &sdp_raw.stream_id {
                Some(id) => format!("a=stream:{id}\r\n"),
                None => String::new(),
            };
            let u_line = match sdp_raw.session_name.as_str() {
                "Playback" | "Download" => format!("u={}:0\r\n", req_user),
                _ => String::new(),
            };
            let mut play_port = channel.channel_play_port.clone();
            let workmode = match sdp_raw.session_name.as_str() {
                "Play" => {
                    play_port = channel.channel_play_port.clone();
                    WorkMode::Play
                }
                "Playback" => {
                    play_port = channel.channel_playback_port.clone();
                    let files = search_video_files_by_time_range(
                        &channel.channel_path,
                        sdp_raw.start_time,
                        sdp_raw.end_time,
                    );
                    // logi!(
                    //     "Received Playback request, found {} matching files: {:#?}",
                    //     files.len(),
                    //     files
                    // );
                    WorkMode::Playback {
                        file_path: files,
                        start_time: sdp_raw.start_time.to_string(),
                        end_time: sdp_raw.end_time.to_string(),
                    }
                }
                "Download" => {
                    play_port = channel.channel_playback_port.clone();
                    let files = search_video_files_by_time_range(
                        &channel.channel_path,
                        sdp_raw.start_time,
                        sdp_raw.end_time,
                    );
                    WorkMode::Download { file_path: files }
                }
                _ => WorkMode::Play,
            };
            let sdp_resp_body = format!(
                "v=0\r\n\
                o={} 0 0 IN IP4 {}\r\n\
                s={}\r\n\
                {}\
                c=IN IP4 {}\r\n\
                t={} {}\r\n\
                m=video {} {} 96\r\n\
                a=sendonly\r\n\
                a=rtpmap:96 PS/90000\r\n\
                {}{}{}\
                y={}\r\n",
                req_user,
                self.sip_parameters.sip_device_ip,
                sdp_raw.session_name,
                u_line,
                self.sip_parameters.sip_device_ip,
                sdp_raw.start_time,
                sdp_raw.end_time,
                play_port,
                sdp_raw.connect_protocol,
                setup_line,
                connection_line,
                stream_line,
                sdp_raw.ssrc,
            );
            // logi!("SDP response payload:\n{}", sdp_resp_body);
            let call_id = get_req_callid(event);
            let stream_id = if let Some(id) = sdp_raw.stream_id {
                id.parse().unwrap_or(0)
            } else {
                0
            };
            let cfg = RtpSessionConfig {
                channel_num: channel.channel_number,
                channel_id: req_user.clone(),
                stream_id: stream_id,
                call_id: call_id.clone(),
                remote_ip: self.sip_parameters.sip_server_ip.clone(),
                remote_port: sdp_raw.remote_port,
                local_port: play_port.parse().unwrap_or(6000),
                ssrc: sdp_raw.ssrc.parse().unwrap_or(0),
                is_tcp: sdp_raw.is_tcp,
                is_passive: sdp_raw.is_setup_active == Some(true),
                is_quit: false,
                work_mode: workmode,
            };
            // logi!("RTP session config: {:#?}", cfg);
            self.pending_rtp_configs.insert(call_id, cfg);
            self.event_sdp_answer(event, 200, &sdp_resp_body)?;
        }
        Ok(())
    }
}
impl SipClient {
    fn event_msg_answer(&self, event: *mut eXosip_event, status_code: i32) -> Result<()> {
        if event.is_null() {
            return Err(anyhow!("event is null"));
        }
        let _guard = self.lock();
        unsafe {
            let mut msg: *mut osip_message_t = std::ptr::null_mut();
            let ret =
                eXosip_message_build_answer(self.e_xosip, (*event).tid, status_code, &mut msg);
            if ret == 0 && !msg.is_null() {
                eXosip_message_send_answer(self.e_xosip, (*event).tid, status_code, msg);
            } else {
                let fallback = if status_code >= 400 { status_code } else { 400 };
                eXosip_message_send_answer(
                    self.e_xosip,
                    (*event).tid,
                    fallback,
                    std::ptr::null_mut(),
                );
                return Err(anyhow!("build message answer fail, ret: {}", ret));
            }
        }
        Ok(())
    }

    fn event_call_answer(&self, event: *mut eXosip_event, status_code: i32) -> Result<()> {
        if event.is_null() {
            return Err(anyhow!("event is null"));
        }
        let _guard = self.lock();
        unsafe {
            match status_code {
                100 | 400 => {
                    eXosip_call_send_answer(
                        self.e_xosip,
                        (*event).tid,
                        status_code,
                        std::ptr::null_mut(),
                    );
                }
                _ => {
                    let mut msg: *mut osip_message_t = std::ptr::null_mut();
                    let ret =
                        eXosip_call_build_answer(self.e_xosip, (*event).tid, status_code, &mut msg);
                    if ret == 0 && !msg.is_null() {
                        eXosip_call_send_answer(self.e_xosip, (*event).tid, status_code, msg);
                    } else {
                        let fallback = if status_code >= 400 { status_code } else { 400 };
                        eXosip_call_send_answer(
                            self.e_xosip,
                            (*event).tid,
                            fallback,
                            std::ptr::null_mut(),
                        );
                        return Err(anyhow!("build call answer fail, ret: {}", ret));
                    }
                }
            };
        }
        Ok(())
    }

    fn event_xml_answer(&self, xml_str: &str) -> Result<()> {
        let method = to_cstr("MESSAGE", "message")?;
        let to = to_cstr(
            format!(
                "sip:{}@{}",
                self.sip_parameters.sip_server_id, self.sip_parameters.sip_server_domain,
            )
            .as_str(),
            "alive \"to\" trans",
        )?;
        let from = to_cstr(
            format!(
                "sip:{}@{}",
                self.sip_parameters.sip_device_id, self.sip_parameters.sip_server_domain
            )
            .as_str(),
            "alive \"from\" trans",
        )?;
        let route = to_cstr(
            format!(
                "sip:{}:{}",
                self.sip_parameters.sip_server_ip, self.sip_parameters.sip_server_port
            )
            .as_str(),
            "alive \"route\" trans",
        )?;
        let _guard = self.lock();
        unsafe {
            let mut msg: *mut osip_message_t = std::ptr::null_mut();
            let ret = eXosip_message_build_request(
                self.e_xosip,
                &mut msg,
                method.as_ptr(),
                to.as_ptr(),
                from.as_ptr(),
                route.as_ptr(),
            );
            if ret != 0 || msg.is_null() {
                return Err(anyhow!("eXosip_message_build_request failed, ret: {}", ret));
            }

            let content_type = match to_gbk_cstr("Application/MANSCDP+xml", "trans catalog MANSCDP")
            {
                std::result::Result::Ok(ct) => ct,
                std::result::Result::Err(e) => {
                    osip_message_free(msg);
                    return Err(e);
                }
            };
            let body_cstr = match to_gbk_cstr(xml_str, "trans catalog xml") {
                std::result::Result::Ok(b) => b,
                std::result::Result::Err(e) => {
                    osip_message_free(msg);
                    return Err(e);
                }
            };

            osip_message_set_content_type(msg, content_type.as_ptr());
            osip_message_set_body(msg, body_cstr.as_ptr(), body_cstr.as_bytes().len());

            eXosip_message_send_request(self.e_xosip, msg);
        }
        Ok(())
    }

    fn event_sdp_answer(
        &self,
        event: *mut eXosip_event,
        status_code: i32,
        sdp_info: &str,
    ) -> Result<()> {
        if event.is_null() {
            return Err(anyhow!("event is null"));
        }
        let _guard = self.lock();
        unsafe {
            match status_code {
                100 => {
                    eXosip_call_send_answer(self.e_xosip, (*event).tid, 100, std::ptr::null_mut());
                }
                _ => {
                    let mut msg: *mut osip_message_t = std::ptr::null_mut();
                    let ret =
                        eXosip_call_build_answer(self.e_xosip, (*event).tid, status_code, &mut msg);
                    if ret == 0 && !msg.is_null() {
                        let content_type =
                            match to_gbk_cstr("APPLICATION/SDP", "trans application/sdp") {
                                std::result::Result::Ok(ct) => ct,
                                std::result::Result::Err(e) => {
                                    osip_message_free(msg);
                                    return Err(e);
                                }
                            };
                        let body_cstr = match to_gbk_cstr(sdp_info, "trans sdp body") {
                            std::result::Result::Ok(b) => b,
                            std::result::Result::Err(e) => {
                                osip_message_free(msg);
                                return Err(e);
                            }
                        };

                        osip_message_set_content_type(msg, content_type.as_ptr());
                        osip_message_set_body(msg, body_cstr.as_ptr(), body_cstr.as_bytes().len());

                        eXosip_call_send_answer(self.e_xosip, (*event).tid, status_code, msg);
                    } else {
                        let fallback = if status_code >= 400 { status_code } else { 400 };
                        eXosip_call_send_answer(
                            self.e_xosip,
                            (*event).tid,
                            fallback,
                            std::ptr::null_mut(),
                        );
                        return Err(anyhow!("build call sdp answer fail, ret: {}", ret));
                    }
                }
            }
        }
        Ok(())
    }
    fn event_msg_catalog_response(&self, sn: &str) -> Result<()> {
        let catalog_xml = build_catalog_xml(&self.sip_parameters, sn);
        self.event_xml_answer(&catalog_xml)?;
        Ok(())
    }
    fn event_msg_deviceinfo_response(&self, sn: &str) -> Result<()> {
        let deviceinfo_xml = build_deviceinfo_xml(&self.sip_parameters, sn);
        self.event_xml_answer(&deviceinfo_xml)?;
        Ok(())
    }
    fn event_msg_devicestatus_response(&self, sn: &str) -> Result<()> {
        let devicestatus_xml = build_devicestatus_xml(&self.sip_parameters, sn);
        self.event_xml_answer(&devicestatus_xml)?;
        Ok(())
    }
    fn event_msg_recordinfo_response(
        &self,
        channel_id: &str,
        sn: &str,
        start_time: &str,
        end_time: &str,
    ) -> Result<()> {
        logi!(
            "收到 RecordInfo 历史录像检索请求, 通道: {}, SN: {}, 时间范围: {} -> {}",
            channel_id,
            sn,
            start_time,
            end_time
        );
        let recordinfo_xml =
            build_recordinfo_xml(&self.sip_parameters, channel_id, sn, start_time, end_time);

        self.event_xml_answer(&recordinfo_xml)?;
        Ok(())
    }

    #[allow(dead_code)]
    fn event_msg_devicecontrol_response(&self, channel_id: &str, sn: &str) -> Result<()> {
        let devicecontrol_xml = build_devicecontrol_xml(channel_id, sn);
        self.event_xml_answer(&devicecontrol_xml)?;
        Ok(())
    }
}
