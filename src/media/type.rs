use anyhow::{Result, anyhow};
use std::io::Write;
use std::net::{SocketAddr, TcpStream, UdpSocket};
pub(super) enum RtpSocket {
    Udp {
        socket: UdpSocket,
        rtcp_socket: Option<UdpSocket>,
        remote_addr: SocketAddr,
    },
    Tcp(TcpStream),
    None,
}
impl RtpSocket {
    pub fn send_rtp(&mut self, data: &[u8]) -> Result<()> {
        match self {
            RtpSocket::Udp {
                socket,
                remote_addr,
                ..
            } => {
                socket.send_to(data, *remote_addr)?;
            }
            RtpSocket::Tcp(stream) => {
                let len = data.len() as u16;
                let header: [u8; 4] = [0x24, 0x00, (len >> 8) as u8, (len & 0xFF) as u8];
                stream.write_all(&header)?;
                stream.write_all(data)?;
            }
            RtpSocket::None => {
                return Err(anyhow!("rtp socket is none"));
            }
        }
        Ok(())
    }
    pub fn try_clone(&self) -> Result<Self> {
        match self {
            RtpSocket::Udp {
                socket,
                rtcp_socket,
                remote_addr,
            } => {
                let cloned_socket = socket.try_clone()?;
                let cloned_rtcp = match rtcp_socket {
                    Some(rtcp) => Some(rtcp.try_clone()?),
                    None => None,
                };
                Ok(RtpSocket::Udp {
                    socket: cloned_socket,
                    rtcp_socket: cloned_rtcp,
                    remote_addr: *remote_addr,
                })
            }
            RtpSocket::Tcp(stream) => {
                let cloned = stream.try_clone()?;
                Ok(RtpSocket::Tcp(cloned))
            }
            RtpSocket::None => Err(anyhow!("rtp socket is none")),
        }
    }
    pub fn recv_rtcp(&mut self) -> Result<()> {
        match self {
            RtpSocket::Udp {
                rtcp_socket: Some(rtcp_sock),
                ..
            } => {
                let _ = rtcp_sock.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                let mut buf = [0; 1024];
                match rtcp_sock.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        parse_and_log_rtcp(&buf[..n], src);
                        Ok(())
                    }
                    Err(ref e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        Ok(())
                    }
                    Err(e) => Err(anyhow!("RTCP socket error: {}", e)),
                }
            }
            _ => Ok(()),
        }
    }
}

fn parse_and_log_rtcp(buf: &[u8], src: SocketAddr) {
    if buf.len() < 8 {
        logi!(
            "[UDP RTCP] Recv from {}, len {} bytes too short: {:02X?}",
            src,
            buf.len(),
            buf
        );
        return;
    }

    let _version = (buf[0] >> 6) & 0x03;
    let _padding = (buf[0] >> 5) & 0x01;
    let count = buf[0] & 0x1F;
    let packet_type = buf[1];
    let length = u16::from_be_bytes([buf[2], buf[3]]);
    let sender_ssrc = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);

    let type_name = match packet_type {
        200 => "SR (Sender Report)",
        201 => "RR (Receiver Report)",
        202 => "SDES (Source Description)",
        203 => "BYE (Goodbye)",
        204 => "APP (Application Defined)",
        _ => "Unknown RTCP",
    };

    if packet_type == 201 && count >= 1 && buf.len() >= 32 {
        let media_ssrc = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let fraction_lost = buf[12];
        let raw_lost = u32::from_be_bytes([0, buf[13], buf[14], buf[15]]);
        let cumulative_lost: i32 = if (raw_lost & 0x0080_0000) != 0 {
            (raw_lost | 0xFF00_0000) as i32
        } else {
            raw_lost as i32
        };
        let highest_seq = u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]);
        let jitter = u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]);

        logi!(
            "\n[RTCP Unpack] From {}, Type: {} (0x{:02X}), Sender SSRC: 0x{:08X} ({}), Blocks: {}, Length: {} words\n\
               ├─ Target Media SSRC: 0x{:08X} ({})\n\
               ├─ Packet Loss Rate: {:.2}% (Fraction Lost: {}/256)\n\
               ├─ Cumulative Lost: {} pkts\n\
               ├─ Max Received Seq: {}\n\
               └─ Interarrival Jitter: {}ms",
            src,
            type_name,
            packet_type,
            sender_ssrc,
            sender_ssrc,
            count,
            length,
            media_ssrc,
            media_ssrc,
            (fraction_lost as f32 / 256.0) * 100.0,
            fraction_lost,
            cumulative_lost,
            highest_seq,
            jitter
        );
    } else {
        logi!(
            "\n[RTCP Unpack] From {}, Type: {} (0x{:02X}), Sender SSRC: 0x{:08X} ({}), Blocks: {}, Length: {} words",
            src,
            type_name,
            packet_type,
            sender_ssrc,
            sender_ssrc,
            count,
            length
        );
    }
}
#[derive(Debug, Clone)]
pub struct RtpSessionConfig {
    pub channel_num: u32,
    pub stream_id: u32, // 0: 主码流 (Main Stream), 1: 子码流 (Sub Stream)
    pub channel_id: String,
    pub call_id: String,
    pub remote_ip: String,
    pub remote_port: u16,
    pub local_port: u16,
    pub ssrc: u32,
    pub is_tcp: bool,
    pub is_passive: bool,
    pub is_quit: bool,
    pub work_mode: WorkMode,
}
pub enum RtpInfo {
    PlaybackSpeedup(f32),
    PlaybackPause,
    PlaybackPlay(i32),
}
pub enum RtpCommand {
    Quit,
    Start(RtpSessionConfig),
    Info(String, RtpInfo),
    Stop(String),
}

#[derive(Debug, Clone)]
pub enum WorkMode {
    Play,
    Playback {
        file_path: Vec<String>,
        start_time: String,
        end_time: String,
    },
    Download {
        file_path: Vec<String>,
    },
}
