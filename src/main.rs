mod ffi;
mod sip;
use anyhow::Result;
fn main() -> Result<()> {
    let sip_param = sip::r#type::SipParameters {
        sip_server_id: String::from("4401020049"),
        sip_server_domain: String::from("4401020049"),
        sip_server_ip: String::from("192.168.30.171"),
        sip_server_port: 5060,
        sip_device_ip: String::from("192.168.30.214"),
        sip_device_port: 5061,
        sip_device_id: String::from("44030600001120000000"),
        sip_username: String::from("rs-test"),
        sip_channel_id: String::from("44030600001120000000"),
        sip_device_password: String::from("admin"),
        sip_expires: 900,
        sip_keeplive_interval: 60,
        is_secure: 0,
        trans_type: sip::r#type::GB28181TransType::GB28181TransTypeUDP,
        registerid: 0,
    };
    let mut sipclient = sip::sipclient::SipClient::new(sip_param)?;
    sipclient.init();
    sipclient.register()?;
    sipclient.run();
    println!("Hello, world!");
    Ok(())
}
