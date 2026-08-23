use crate::sip::sipclient::SipClient;
use anyhow::Result;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
/// 外部 SIP 控制句柄（Handle）
pub struct SipClientHandle {
    quit_signal: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl SipClientHandle {
    pub fn new(quit_signal: Arc<AtomicBool>, join_handle: JoinHandle<()>) -> Self {
        Self {
            quit_signal,
            join_handle: Some(join_handle),
        }
    }

    /// 发送退出信号并等待后台线程彻底 Join 退出、释放资源
    pub fn stop(&mut self) {
        self.quit_signal.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }

    /// 查询 SIP 客户端线程是否已接收到退出信号或已终止
    pub fn is_quit(&self) -> bool {
        self.quit_signal.load(Ordering::Relaxed)
    }
}

impl Drop for SipClientHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 在后台独立线程异步启动 SipClient，并返回控制句柄 SipClientHandle
pub fn start_sip_client_async(mut client: SipClient) -> Result<SipClientHandle> {
    let quit_signal = client.get_quit_signal();
    let join_handle = std::thread::spawn(move || {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            client.run();
        }));
        if let Err(e) = res {
            loge!("SIP 客户端后台线程发生异常 panic: {}", crate::panic_message(&*e));
        }
    });
    Ok(SipClientHandle::new(quit_signal, join_handle))
}
