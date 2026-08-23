pub fn ptz_ctrl(ptzcmd: &str, ctrl_priority: &str) {
    if ptzcmd.is_empty() {
        logw!(
            "[Gimbal Ctrl] Received empty PTZCmd (priority: {})",
            ctrl_priority
        );
        return;
    }

    logi!(
        "[Gimbal Ctrl Mock] Received PTZCmd: {}, Priority: {}",
        ptzcmd,
        ctrl_priority
    );

    // 8 字节 16 进制字符串 (如 A50F01081F0000CE)
    if ptzcmd.len() == 16 && ptzcmd.to_uppercase().starts_with("A5") {
        if let Ok(bytes) = hex_to_bytes(ptzcmd) {
            let cmd_byte1 = bytes[3];
            let cmd_byte2 = bytes[4];
            let pan_speed = bytes[5];
            let tilt_speed = bytes[6];
            let zoom_speed = (bytes[7] >> 4) & 0x0F;

            let mut actions = Vec::new();
            // PTZ 方向与缩放
            if (cmd_byte1 & 0x01) != 0 {
                actions.push("向右(Right)");
            }
            if (cmd_byte1 & 0x02) != 0 {
                actions.push("向左(Left)");
            }
            if (cmd_byte1 & 0x04) != 0 {
                actions.push("向下(Down)");
            }
            if (cmd_byte1 & 0x08) != 0 {
                actions.push("向上(Up)");
            }
            if (cmd_byte1 & 0x10) != 0 {
                actions.push("放大(ZoomIn)");
            }
            if (cmd_byte1 & 0x20) != 0 {
                actions.push("缩小(ZoomOut)");
            }

            // 聚焦 (Focus)
            if (cmd_byte1 & 0x40) != 0 {
                actions.push("聚焦远(FocusFar)");
            }
            if (cmd_byte1 & 0x80) != 0 {
                actions.push("聚焦近(FocusNear)");
            }

            // 光圈 (Iris)
            if (cmd_byte2 & 0x01) != 0 {
                actions.push("光圈关/小(IrisClose)");
            }
            if (cmd_byte2 & 0x02) != 0 {
                actions.push("光圈开/大(IrisOpen)");
            }

            let action_str = if actions.is_empty() {
                "停止/归位(Stop)".to_string()
            } else {
                actions.join(" + ")
            };

            logi!(
                "  └─ Action: {}, Speed: [Pan(水平): {}, Tilt(垂直): {}, Zoom(变焦): {}]",
                action_str,
                pan_speed,
                tilt_speed,
                zoom_speed
            );
        }
    }
}

fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, ()> {
    if hex.len() % 2 != 0 {
        return Err(());
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| ()))
        .collect()
}
