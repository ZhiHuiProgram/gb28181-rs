#ifndef GB28181_RS_H
#define GB28181_RS_H

#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

/**
 * 国标 GB28181 传输协议类型 (FFI C 语言接口枚举)
 */
enum GB28181TransType
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  GB28181TransTypeUDP,
  GB28181TransTypeTCP,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum GB28181TransType GB28181TransType;
#else
typedef uint32_t GB28181TransType;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/**
 * 音视频媒体编码类型 (FFI C 语言接口枚举)
 */
enum GB28181MediaType
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : int32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  GB28181MediaTypeH264 = 0,
  GB28181MediaTypeH265 = 1,
  GB28181MediaTypeAac = 2,
  GB28181MediaTypeG711a = 3,
  GB28181MediaTypeG711u = 4,
  GB28181MediaTypeUnknown = -1,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum GB28181MediaType GB28181MediaType;
#else
typedef int32_t GB28181MediaType;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

typedef void SipClientHandleC;

/**
 * 国标监控通道配置信息 (FFI C 语言接口结构体)
 */
typedef struct ChannelInfoC {
  uint32_t channel_number;
  const char *channel_id;
  const char *channel_play_port;
  const char *channel_playback_port;
  const char *name;
  const char *manufacturer;
  const char *model;
  const char *status;
  const char *channel_path;
} ChannelInfoC;

/**
 * GB28181 客户端初始化与全局参数配置 (FFI C 语言接口结构体)
 */
typedef struct SipParametersC {
  const char *sip_server_id;
  const char *sip_server_domain;
  const char *sip_server_ip;
  int32_t sip_server_port;
  const char *sip_device_ip;
  int32_t sip_device_port;
  const char *sip_device_id;
  const char *sip_device_name;
  const char *sip_manufacturer;
  const char *sip_model;
  const char *sip_firmware_version;
  const char *sip_username;
  const char *sip_device_password;
  int32_t sip_expires;
  uint32_t sip_keeplive_interval;
  int32_t is_secure;
  GB28181TransType trans_type;
  int32_t registerid;
  uint32_t channel_num;
  const struct ChannelInfoC *channels;
} SipParametersC;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

/**
 * 获取最后一次 FFI 操作的错误信息 (线程安全，支持跨线程读取)
 * - `buf`: C 侧提供的接收缓冲区指针
 * - `len`: 缓冲区字节长度
 * - 返回值: 写入缓冲区的实际字节长度 (不含 NUL 终止符)
 */
int32_t gb28181_get_last_error(char *buf, uintptr_t len);

/**
 * 启动 GB28181 客户端服务
 * - `attr`: 指向 C 语言 SipParametersC 结构体的常量指针
 * - 返回值: 成功返回客户端句柄指针；失败返回 NULL (可通过 gb28181_get_last_error 获取具体失败原因)
 */
SipClientHandleC *gb28181_start(const struct SipParametersC *attr);

/**
 * 停止 GB28181 客户端服务
 * - `handle`: 客户端句柄指针 (注意：句柄只能释放一次，调用后 C 侧须将指针置为 NULL)
 */
void gb28181_stop(SipClientHandleC *handle);

/**
 * 查询 SIP 客户端主服务线程是否已退出或终止
 * - `handle`: 客户端句柄指针
 * - 返回值: 1 表示已退出/已终止，0 表示正在正常运行，-1 表示句柄指针为空
 */
int32_t gb28181_get_sip_is_quit(const SipClientHandleC *handle);

/**
 * 查询指定通道的推流是否已退出 (is_quit)
 * - `channel_number`: 通道编号 (从 0 开始)
 * - 返回值: 1 表示已退出/未推流，0 表示正在推流中，-1 表示通道不存在或异常
 */
int32_t gb28181_get_rtp_is_quit(uint32_t channel_number);

/**
 * 查询指定通道的码流 ID (stream_id，0:主码流, 1:子码流)
 * - `channel_number`: 通道编号 (从 0 开始)
 * - 返回值: 成功返回码流 ID (>= 0)，失败或通道不存在返回 -1
 */
int32_t gb28181_get_rtp_stream_id(uint32_t channel_number);

/**
 * C 语言侧向 GB28181 推流缓冲区发送音视频帧数据
 * - `session_id`: 国标会话 ID 或通道编码字符串 (例如 "44030600001310000001")
 * - `data`: 媒体裸流数据指针 (例如 H.264/H.265 NALU 内存首地址)
 * - `data_len`: 字节数据长度
 * - `is_keyframe`: 是否为关键帧 (1: I帧/关键帧, 0: P/B帧)
 * - `timestamp`: 毫秒级时间戳 (PTS/DTS，单位: ms)
 * - `frame_type`: 音视频媒体编码类型 (GB28181MediaType 枚举)
 * - 返回值: 0 表示成功写入缓冲区，-1 表示指针或数据非法/通道不存在，>0 表示队列满/丢帧状态码
 */
int32_t gb28181_send_frame(const char *session_id,
                           const uint8_t *data,
                           uintptr_t data_len,
                           int32_t is_keyframe,
                           uint64_t timestamp,
                           GB28181MediaType frame_type);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* GB28181_RS_H */
