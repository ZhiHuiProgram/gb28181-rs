pub struct SipParameters {
    pub sip_server_id: String,
    pub sip_server_domain: String,
    pub sip_server_ip: String,
    pub sip_server_port: i32,
    pub sip_device_ip: String,
    pub sip_device_port: i32,
    pub sip_device_id: String,
    pub sip_username: String,
    pub sip_channel_id: String,
    pub sip_device_password: String,
    pub sip_expires: i32,
    pub sip_keeplive_interval: u32,
    pub is_secure: i32,
    pub trans_type: GB28181TransType,
    pub registerid: i32,
}

pub enum GB28181TransType {
    GB28181TransTypeUDP,
    GB28181TransTypeTCP,
}

pub(super) enum SipEventType {
    ExosipRegistrationSuccess,
    ExosipRegistrationFailure,
}
