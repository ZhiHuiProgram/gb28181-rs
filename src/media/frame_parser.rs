use crate::media::buffer::MediaType;

/// 超高速 NALU 起始码查找函数
pub fn find_next_start_code(data: &[u8], offset: usize) -> Option<(usize, usize)> {
    let len = data.len();
    if offset + 3 > len {
        return None;
    }
    let sub = &data[offset..];
    if let Some(idx) = sub.windows(3).position(|w| w == [0, 0, 1]) {
        let p = offset + idx; // p 是 00 00 01 中的第一个 00 偏移量
        if p > 0 && data[p - 1] == 0 {
            Some((p - 1, 4)) // 4 字节起始码 00 00 00 01
        } else {
            Some((p, 3)) // 3 字节起始码 00 00 01
        }
    } else {
        None
    }
}

/// 极简防竞争码脱壳 (0x00 0x00 0x03 -> 0x00 0x00)
pub fn unescape_nalu(src: &[u8]) -> Vec<u8> {
    let mut dst = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        if i + 2 < src.len() && src[i] == 0 && src[i + 1] == 0 && src[i + 2] == 3 {
            dst.push(0);
            dst.push(0);
            i += 3;
        } else {
            dst.push(src[i]);
            i += 1;
        }
    }
    dst
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        let mut val = 0u32;
        for _ in 0..n {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = 7 - (self.bit_pos % 8);
            if byte_idx >= self.data.len() {
                return None;
            }
            let bit = ((self.data[byte_idx] >> bit_idx) & 1) as u32;
            val = (val << 1) | bit;
            self.bit_pos += 1;
        }
        Some(val)
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut leading_zeros = 0;
        while self.read_bits(1)? == 0 {
            leading_zeros += 1;
            if leading_zeros > 32 {
                return None;
            }
        }
        if leading_zeros == 0 {
            return Some(0);
        }
        let rest = self.read_bits(leading_zeros)?;
        Some((1u32 << leading_zeros) - 1 + rest)
    }

    fn read_se(&mut self) -> Option<i32> {
        let val = self.read_ue()?;
        if val & 1 != 0 {
            Some(((val + 1) / 2) as i32)
        } else {
            Some(-((val / 2) as i32))
        }
    }
}

fn h264_scaling_list(br: &mut BitReader, size: usize) -> Option<()> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for _ in 0..size {
        if next_scale != 0 {
            let delta_scale = br.read_se()?;
            next_scale = (last_scale + delta_scale + 256) % 256;
        }
        last_scale = if next_scale != 0 {
            next_scale
        } else {
            last_scale
        };
    }
    Some(())
}

/// 从 H.264 SPS NALU 中解析 VUI 定时参数 (time_scale / (2 * num_units_in_tick))
fn parse_h264_sps_vui(sps_payload: &[u8]) -> Option<(u32, u32)> {
    let unescaped = unescape_nalu(sps_payload);
    let mut br = BitReader::new(&unescaped);

    br.read_bits(8)?; // NALU header (1 byte)
    let profile_idc = br.read_bits(8)?;
    br.read_bits(8)?; // constraint flags + reserved
    br.read_bits(8)?; // level_idc
    br.read_ue()?; // seq_parameter_set_id

    let high_profiles = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
    if high_profiles.contains(&profile_idc) {
        let chroma_format_idc = br.read_ue()?;
        if chroma_format_idc == 3 {
            br.read_bits(1)?; // separate_colour_plane_flag
        }
        br.read_ue()?; // bit_depth_luma_minus8
        br.read_ue()?; // bit_depth_chroma_minus8
        br.read_bits(1)?; // qpprime_y_zero_transform_bypass_flag
        let seq_scaling_matrix_present_flag = br.read_bits(1)?;
        if seq_scaling_matrix_present_flag != 0 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                let present = br.read_bits(1)?;
                if present != 0 {
                    let size = if i < 6 { 16 } else { 64 };
                    h264_scaling_list(&mut br, size)?;
                }
            }
        }
    }

    br.read_ue()?; // log2_max_frame_num_minus4
    let pic_order_cnt_type = br.read_ue()?;
    if pic_order_cnt_type == 0 {
        br.read_ue()?; // log2_max_pic_order_cnt_lsb_minus4
    } else if pic_order_cnt_type == 1 {
        br.read_bits(1)?;
        br.read_se()?;
        br.read_se()?;
        let num_ref = br.read_ue()?;
        for _ in 0..num_ref {
            br.read_se()?;
        }
    }

    br.read_ue()?; // max_num_ref_frames
    br.read_bits(1)?; // gaps_in_frame_num_value_allowed_flag
    br.read_ue()?; // pic_width_in_mbs_minus1
    br.read_ue()?; // pic_height_in_map_units_minus1
    let frame_mbs_only_flag = br.read_bits(1)?;
    if frame_mbs_only_flag == 0 {
        br.read_bits(1)?; // mb_adaptive_frame_field_flag
    }
    br.read_bits(1)?; // direct_8x8_inference_flag
    let frame_cropping_flag = br.read_bits(1)?;
    if frame_cropping_flag != 0 {
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
    }

    let vui_present = br.read_bits(1)?;
    if vui_present == 0 {
        return None;
    }

    // VUI parameters
    if br.read_bits(1)? != 0 {
        // aspect_ratio_info_present_flag
        let aspect_ratio_idc = br.read_bits(8)?;
        if aspect_ratio_idc == 255 {
            br.read_bits(16)?;
            br.read_bits(16)?;
        }
    }
    if br.read_bits(1)? != 0 {
        // overscan_info_present_flag
        br.read_bits(1)?;
    }
    if br.read_bits(1)? != 0 {
        // video_signal_type_present_flag
        br.read_bits(3)?;
        br.read_bits(1)?;
        if br.read_bits(1)? != 0 {
            // colour_description_present_flag
            br.read_bits(8)?;
            br.read_bits(8)?;
            br.read_bits(8)?;
        }
    }
    if br.read_bits(1)? != 0 {
        // chroma_loc_info_present_flag
        br.read_ue()?;
        br.read_ue()?;
    }

    let timing_info_present_flag = br.read_bits(1)?;
    if timing_info_present_flag == 0 {
        return None;
    }

    let num_units_in_tick = br.read_bits(32)?;
    let time_scale = br.read_bits(32)?;
    let _fixed_frame_rate_flag = br.read_bits(1)?;

    if num_units_in_tick == 0 || time_scale == 0 {
        return None;
    }

    Some((time_scale, 2 * num_units_in_tick))
}

// ---------------- H.265 (HEVC) ----------------

fn hevc_skip_profile_tier_level(br: &mut BitReader, max_sub_layers_minus1: usize) -> Option<()> {
    // general部分: 96 bits (profile 88 + level_idc 8)
    br.read_bits(96)?;

    let mut sub_profile_present = vec![false; max_sub_layers_minus1];
    let mut sub_level_present = vec![false; max_sub_layers_minus1];
    for i in 0..max_sub_layers_minus1 {
        sub_profile_present[i] = br.read_bits(1)? != 0;
        sub_level_present[i] = br.read_bits(1)? != 0;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            br.read_bits(2)?; // reserved_zero_2bits
        }
    }
    for i in 0..max_sub_layers_minus1 {
        if sub_profile_present[i] {
            br.read_bits(88)?;
        }
        if sub_level_present[i] {
            br.read_bits(8)?;
        }
    }
    Some(())
}

fn hevc_scaling_list_data(br: &mut BitReader) -> Option<()> {
    for size_id in 0..4 {
        let matrix_step = if size_id == 3 { 3 } else { 1 };
        for _matrix_id in (0..6).step_by(matrix_step) {
            let pred_mode_flag = br.read_bits(1)?;
            if pred_mode_flag == 0 {
                br.read_ue()?; // scaling_list_pred_matrix_id_delta
            } else {
                let coef_num = std::cmp::min(64, 1 << (4 + (size_id << 1)));
                if size_id > 1 {
                    br.read_se()?; // scaling_list_dc_coef_minus8
                }
                for _ in 0..coef_num {
                    br.read_se()?; // scaling_list_delta_coef
                }
            }
        }
    }
    Some(())
}

/// 从 H.265 (HEVC) SPS NALU 中解析 VUI 定时参数 (time_scale / num_units_in_tick)
fn parse_hevc_sps_vui(sps_payload: &[u8]) -> Option<(u32, u32)> {
    let unescaped = unescape_nalu(sps_payload);
    let mut br = BitReader::new(&unescaped);

    br.read_bits(16)?; // 跳过 NALU header (2 bytes)
    br.read_bits(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = br.read_bits(3)? as usize;
    br.read_bits(1)?; // sps_temporal_id_nesting_flag

    hevc_skip_profile_tier_level(&mut br, max_sub_layers_minus1)?;

    br.read_ue()?; // sps_seq_parameter_set_id
    let chroma_format_idc = br.read_ue()?;
    if chroma_format_idc == 3 {
        br.read_bits(1)?; // separate_colour_plane_flag
    }
    br.read_ue()?; // pic_width_in_luma_samples
    br.read_ue()?; // pic_height_in_luma_samples
    if br.read_bits(1)? != 0 {
        // conformance_window_flag
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
    }
    br.read_ue()?; // bit_depth_luma_minus8
    br.read_ue()?; // bit_depth_chroma_minus8
    br.read_ue()?; // log2_max_pic_order_cnt_lsb_minus4

    let sub_layer_ordering_info_present = br.read_bits(1)?;
    let start = if sub_layer_ordering_info_present != 0 {
        0
    } else {
        max_sub_layers_minus1
    };
    for _ in start..=max_sub_layers_minus1 {
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
    }

    br.read_ue()?; // log2_min_luma_coding_block_size_minus3
    br.read_ue()?; // log2_diff_max_min_luma_coding_block_size
    br.read_ue()?; // log2_min_luma_transform_block_size_minus2
    br.read_ue()?; // log2_diff_max_min_luma_transform_block_size
    br.read_ue()?; // max_transform_hierarchy_depth_inter
    br.read_ue()?; // max_transform_hierarchy_depth_intra

    let scaling_list_enabled_flag = br.read_bits(1)?;
    if scaling_list_enabled_flag != 0 {
        if br.read_bits(1)? != 0 {
            // sps_scaling_list_data_present_flag
            hevc_scaling_list_data(&mut br)?;
        }
    }

    br.read_bits(1)?; // amp_enabled_flag
    br.read_bits(1)?; // sample_adaptive_offset_enabled_flag
    let pcm_enabled_flag = br.read_bits(1)?;
    if pcm_enabled_flag != 0 {
        br.read_bits(4)?;
        br.read_bits(4)?;
        br.read_ue()?;
        br.read_ue()?;
        br.read_bits(1)?;
    }

    let num_short_term_ref_pic_sets = br.read_ue()?;
    let mut num_delta_pocs = Vec::new();
    for idx in 0..num_short_term_ref_pic_sets {
        let inter_pred_flag = if idx != 0 { br.read_bits(1)? } else { 0 };
        if inter_pred_flag != 0 {
            br.read_bits(1)?; // delta_rps_sign
            br.read_ue()?; // abs_delta_rps_minus1
            let ref_idx = (idx - 1) as usize;
            let n_ref = num_delta_pocs.get(ref_idx).cloned().unwrap_or(0);
            for _ in 0..=(n_ref as usize) {
                let used = br.read_bits(1)?;
                if used == 0 {
                    br.read_bits(1)?; // use_delta_flag
                }
            }
            num_delta_pocs.push(n_ref);
        } else {
            let num_neg = br.read_ue()?;
            let num_pos = br.read_ue()?;
            for _ in 0..num_neg {
                br.read_ue()?;
                br.read_bits(1)?;
            }
            for _ in 0..num_pos {
                br.read_ue()?;
                br.read_bits(1)?;
            }
            num_delta_pocs.push(num_neg + num_pos);
        }
    }

    let long_term_ref_pics_present_flag = br.read_bits(1)?;
    if long_term_ref_pics_present_flag != 0 {
        let num_long_term_ref_pics_sps = br.read_ue()?;
        for _ in 0..num_long_term_ref_pics_sps {
            br.read_bits(4)?; // 近似跳过
            br.read_bits(1)?;
        }
    }

    br.read_bits(1)?; // sps_temporal_mvp_enabled_flag
    br.read_bits(1)?; // strong_intra_smoothing_enabled_flag

    let vui_present = br.read_bits(1)?;
    if vui_present == 0 {
        return None;
    }

    // vui_parameters()
    if br.read_bits(1)? != 0 {
        // aspect_ratio_info_present_flag
        let idc = br.read_bits(8)?;
        if idc == 255 {
            br.read_bits(16)?;
            br.read_bits(16)?;
        }
    }
    if br.read_bits(1)? != 0 {
        // overscan_info_present_flag
        br.read_bits(1)?;
    }
    if br.read_bits(1)? != 0 {
        // video_signal_type_present_flag
        br.read_bits(3)?;
        br.read_bits(1)?;
        if br.read_bits(1)? != 0 {
            br.read_bits(8)?;
            br.read_bits(8)?;
            br.read_bits(8)?;
        }
    }
    if br.read_bits(1)? != 0 {
        // chroma_loc_info_present_flag
        br.read_ue()?;
        br.read_ue()?;
    }
    br.read_bits(1)?; // neutral_chroma_indication_flag
    br.read_bits(1)?; // field_seq_flag
    br.read_bits(1)?; // frame_field_info_present_flag
    if br.read_bits(1)? != 0 {
        // default_display_window_flag
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
        br.read_ue()?;
    }

    let timing_info_present_flag = br.read_bits(1)?;
    if timing_info_present_flag == 0 {
        return None;
    }

    let num_units_in_tick = br.read_bits(32)?;
    let time_scale = br.read_bits(32)?;
    if num_units_in_tick == 0 {
        return None;
    }
    Some((time_scale, num_units_in_tick))
}

/// 从视频数据缓冲区中全面扫描起始码，检测格式 (H.264/H.265) 以及 SPS 帧率
pub fn judge_frametype(frame_bytes: &[u8]) -> Option<(MediaType, u64)> {
    let mut offset = 0;
    let mut fallback_media_type: Option<MediaType> = None;

    while let Some((pos, len)) = find_next_start_code(frame_bytes, offset) {
        let idx = pos + len;
        if idx >= frame_bytes.len() {
            break;
        }
        let b0 = frame_bytes[idx];
        let h264_type = b0 & 0x1F;
        let hevc_type = (b0 >> 1) & 0x3F;

        // 1. 优先尝试解析 H.264 SPS (type 7)
        if h264_type == 7 {
            let sps_payload = &frame_bytes[idx..];
            if let Some((time_scale, denominator)) = parse_h264_sps_vui(sps_payload) {
                if denominator > 0 && time_scale > 0 {
                    let fps = (time_scale as f64 / denominator as f64).round() as u64;
                    if (1..=120).contains(&fps) {
                        return Some((MediaType::H264, fps));
                    }
                }
            }
            fallback_media_type = Some(MediaType::H264);
        }

        // 2. 优先尝试解析 H.265 SPS (type 33)
        let is_valid_hevc_hdr = idx + 1 < frame_bytes.len() && (frame_bytes[idx + 1] & 0x07) != 0;
        if hevc_type == 33 && is_valid_hevc_hdr {
            let sps_payload = &frame_bytes[idx..];
            if let Some((time_scale, num_units)) = parse_hevc_sps_vui(sps_payload) {
                if num_units > 0 && time_scale > 0 {
                    let fps = (time_scale as f64 / num_units as f64).round() as u64;
                    if (1..=120).contains(&fps) {
                        return Some((MediaType::H265, fps));
                    }
                }
            }
            fallback_media_type = Some(MediaType::H265);
        }

        // 3. 次级特征记录 (无 VUI 时的备选)
        if fallback_media_type.is_none() {
            if h264_type == 5 || h264_type == 8 {
                fallback_media_type = Some(MediaType::H264);
            } else if (hevc_type == 32 || (16..=21).contains(&hevc_type)) && is_valid_hevc_hdr {
                fallback_media_type = Some(MediaType::H265);
            }
        }

        offset = idx;
    }

    fallback_media_type.map(|media_type| (media_type, 15))
}
