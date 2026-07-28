use super::r#type::*;
use crate::{
    ffi::*,
    sip::r#type::GB28181TransType::{GB28181TransTypeTCP, GB28181TransTypeUDP},
};
use anyhow::{Context, Result, anyhow};
use libc::{AF_INET, IPPROTO_TCP, IPPROTO_UDP};
use std::{any::Any, ffi::CString};
pub struct SipClient {
    e_xosip: *mut eXosip_t,
    sip_parameters: SipParameters,
    is_quit: bool,
}
impl SipClient {
    pub fn new(sip_parameters: SipParameters) -> Result<Self> {
        unsafe {
            let e_xosip = eXosip_malloc();
            if e_xosip.is_null() {
                return Err(anyhow!("eXosip_malloc failed"));
            };
            eXosip_init(e_xosip);
            return Ok(Self {
                e_xosip,
                sip_parameters,
                is_quit: false,
            });
        };
    }
    pub fn init(&self) -> i32 {
        let s_trans_type = match self.sip_parameters.trans_type {
            GB28181TransTypeTCP => IPPROTO_TCP,
            GB28181TransTypeUDP => IPPROTO_UDP,
        };
        // 绑定具体 IP，让 eXosip 能正确填写 Via 头中的本机地址
        let local_ip = to_cstr(&self.sip_parameters.sip_device_ip, "sip_device_ip")
            .expect("sip_device_ip 含非法字符");
        unsafe {
            eXosip_listen_addr(
                self.e_xosip,
                s_trans_type,
                local_ip.as_ptr(),
                self.sip_parameters.sip_device_port,
                AF_INET,
                self.sip_parameters.is_secure,
            )
        }
    }
    pub fn register(&mut self) -> Result<()> {
        unsafe {
            // CString 必须绑定到具名变量，确保它在 FFI 调用期间保持存活
            let sip_username = to_cstr(self.sip_parameters.sip_username.as_str(), "sip_username")?;
            let sip_device_id =
                to_cstr(self.sip_parameters.sip_device_id.as_str(), "sip_device_id")?;
            let sip_device_password = to_cstr(
                self.sip_parameters.sip_device_password.as_str(),
                "sip_device_password",
            )?;

            eXosip_add_authentication_info(
                self.e_xosip,
                sip_username.as_ptr(),
                sip_device_id.as_ptr(),
                sip_device_password.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            );

            let mut msg: *mut osip_message_t = std::ptr::null_mut();
            let form = format!(
                "sip:{}@{}:{}",
                self.sip_parameters.sip_device_id,
                self.sip_parameters.sip_device_ip,
                self.sip_parameters.sip_device_port
            );
            let proxy = format!(
                "sip:{}@{}:{}",
                self.sip_parameters.sip_server_id,
                self.sip_parameters.sip_server_ip,
                self.sip_parameters.sip_server_port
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

            self.sip_parameters.registerid = eXosip_register_build_initial_register(
                self.e_xosip,
                c_form.as_ptr(),
                c_proxy.as_ptr(),
                c_contact.as_ptr(),
                self.sip_parameters.sip_expires,
                &mut msg,
            );
            print_sip_msg(msg)?;
            eXosip_register_send_register(self.e_xosip, self.sip_parameters.registerid, msg);
        }
        Ok(())
    }
    pub fn run(&mut self) {
        self.is_quit = false;
        while !self.is_quit {
            unsafe {
                let exosip_event = eXosip_event_wait(self.e_xosip, 0, 200);
                if !exosip_event.is_null() {
                    parse_exosip_event(exosip_event);
                } else {
                    continue;
                }
                eXosip_event_free(exosip_event);
            }
        }
    }
    pub fn exit(&self) {}
}
fn parse_exosip_event(exosip_event: *mut eXosip_event) {
    let type_ = unsafe { (*exosip_event).type_ };
    match type_ {
        eXosip_event_type_EXOSIP_REGISTRATION_SUCCESS => println!("注册成功"),
        eXosip_event_type_EXOSIP_REGISTRATION_FAILURE => println!("注册失败"),
        eXosip_event_type_EXOSIP_CALL_INVITE => println!("收到呼叫"),
        eXosip_event_type_EXOSIP_CALL_ACK => println!("收到ACK"),
        eXosip_event_type_EXOSIP_CALL_CLOSED => println!("通话结束"),
        eXosip_event_type_EXOSIP_MESSAGE_NEW => println!("收到消息"),
        other => println!("未知事件: {other}"),
    }
}
fn print_sip_msg(msg: *mut osip_message_t) -> Result<()> {
    let mut msg_str: *mut u8 = std::ptr::null_mut();
    let mut msg_len: usize = 0;
    unsafe {
        osip_message_to_str(msg, &mut msg_str, &mut msg_len);
        if !msg_str.is_null() {
            let cstr = std::ffi::CStr::from_ptr(msg_str).to_str()?;
            println!("SIP报文:\n{}", cstr);
            libc::free(msg_str as *mut libc::c_void);
        }
    }
    Ok(())
}
fn to_cstr(s: &str, err_msg: &str) -> Result<CString> {
    CString::new(s).with_context(|| format!("{} trans", err_msg))
}
