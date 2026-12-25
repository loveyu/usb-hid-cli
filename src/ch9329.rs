use std::io::{Read, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

pub const FRAME_HEAD: [u8; 2] = [0x57, 0xAB];
pub const BROADCAST_ADDR: u8 = 0xFF;

/// 单次命令等待响应时的接收缓冲上限，防止故障串口持续吐噪声导致内存无界增长
const MAX_RX_BUF_LEN: usize = 4096;
/// CH9329/CH9329F 单帧响应数据区上限（标准配置响应为 50 字节，预留 64 字节）
const MAX_RESP_DATA_LEN: usize = 64;

pub const CMD_GET_INFO: u8 = 0x01;
pub const CMD_SEND_KB_GENERAL_DATA: u8 = 0x02;
pub const CMD_SEND_KB_MEDIA_DATA: u8 = 0x03;
pub const CMD_SEND_MS_ABS_DATA: u8 = 0x04;
pub const CMD_SEND_MS_REL_DATA: u8 = 0x05;

/// 鼠标按键掩码（与设备 HID 描述符一致，支持 5 键）
pub const MOUSE_BTN_NONE: u8 = 0x00;
pub const MOUSE_BTN_LEFT: u8 = 0x01;
pub const MOUSE_BTN_RIGHT: u8 = 0x02;
pub const MOUSE_BTN_MIDDLE: u8 = 0x04;
pub const MOUSE_BTN_BACK: u8 = 0x08;
pub const MOUSE_BTN_FORWARD: u8 = 0x10;

/// 绝对鼠标最大坐标值（12-bit: 0..=4095）
pub const ABS_MAX_COORD: u16 = 4095;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub version_raw: u8,
    pub usb_connected: bool,
    pub num_lock: bool,
    pub caps_lock: bool,
    pub scroll_lock: bool,
    pub is_ch9329f: bool,
}

impl DeviceInfo {
    pub fn from_payload(data: &[u8]) -> Result<Self> {
        if data.len() < 8 {
            bail!(
                "CMD_GET_INFO 响应长度不足：期望至少 8 字节，实际 {} 字节",
                data.len()
            );
        }
        let led = data[2];
        Ok(Self {
            version_raw: data[0],
            usb_connected: data[1] == 0x01,
            num_lock: (led & 0x01) != 0,
            caps_lock: (led & 0x02) != 0,
            scroll_lock: (led & 0x04) != 0,
            is_ch9329f: data[4] == b'F',
        })
    }

    pub fn version_string(&self) -> String {
        if self.version_raw >= 0x30 {
            let minor = self.version_raw - 0x30;
            format!("V1.{minor} (0x{:02X})", self.version_raw)
        } else {
            format!("0x{:02X}", self.version_raw)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseFrame {
    pub addr: u8,
    pub cmd: u8,
    pub data: Vec<u8>,
}

/// 构造 CH9329 串口协议帧：57 AB ADDR CMD LEN DATA... SUM
pub fn build_frame(addr: u8, cmd: u8, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > u8::MAX as usize {
        bail!("协议数据长度超出 255 字节上限: {}", data.len());
    }
    let mut frame = Vec::with_capacity(6 + data.len());
    frame.extend_from_slice(&FRAME_HEAD);
    frame.push(addr);
    frame.push(cmd);
    frame.push(data.len() as u8);
    frame.extend_from_slice(data);
    let sum = checksum(&frame);
    frame.push(sum);
    Ok(frame)
}

pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// 从接收缓冲中提取下一条匹配目标地址与命令特征且校验通过的响应帧；
/// 支持跳过杂散字节、错误地址帧以及带任意 LEN 的伪帧头 57 AB 重同步。
pub fn pop_response_frame(
    buf: &mut Vec<u8>,
    expected_addr: u8,
    expected_cmd: u8,
    bad_checksums: &mut usize,
) -> Option<ResponseFrame> {
    let ok_cmd = expected_cmd | 0x80;
    let mut cursor = 0usize;
    let mut earliest_pending: Option<usize> = None;

    while cursor + 1 < buf.len() {
        let Some(rel) = buf[cursor..].windows(2).position(|w| w == FRAME_HEAD) else {
            break;
        };

        let start = cursor + rel;
        let slice = &buf[start..];
        if slice.len() < 6 {
            earliest_pending.get_or_insert(start);
            break;
        }

        let addr = slice[2];
        let cmd = slice[3];
        let len = slice[4] as usize;
        let header_plausible = addr_matches(expected_addr, addr)
            && (cmd == ok_cmd || (cmd & 0xC0) == 0xC0)
            && len <= MAX_RESP_DATA_LEN;
        if !header_plausible {
            cursor = start + 1;
            continue;
        }

        let total = 5 + len + 1;
        if slice.len() < total {
            // 保留潜在未收全帧起点，同时继续向后试探，防止伪帧头截停后方已完整到达的真帧
            earliest_pending.get_or_insert(start);
            cursor = start + 1;
            continue;
        }

        let expected_sum = checksum(&slice[..total - 1]);
        let actual_sum = slice[total - 1];
        if expected_sum == actual_sum {
            let frame = ResponseFrame {
                addr,
                cmd,
                data: slice[5..5 + len].to_vec(),
            };
            buf.drain(..start + total);
            return Some(frame);
        }

        // 遇到伪帧头 57 AB 时推进 1 字节继续重同步，避免被前置噪声直接打断
        *bad_checksums += 1;
        cursor = start + 1;
    }

    if let Some(keep_from) = earliest_pending {
        if keep_from > 0 {
            buf.drain(..keep_from);
        }
    } else if !buf.is_empty() {
        let keep_from = if buf.last() == Some(&FRAME_HEAD[0]) {
            buf.len() - 1
        } else {
            buf.len()
        };
        buf.drain(..keep_from);
    }
    None
}

/// 将大范围相对位移或滚轮值拆分为每次最多 ±127 的步进序列
pub fn split_rel_delta(mut delta: i32) -> Vec<i8> {
    if delta == 0 {
        return vec![0];
    }
    let mut steps = Vec::new();
    while delta != 0 {
        let step = delta.clamp(-127, 127) as i8;
        steps.push(step);
        delta -= step as i32;
    }
    steps
}

/// 将屏幕像素坐标换算到 CH9329 绝对坐标范围（0..=4095）
pub fn scale_abs_coord(pos: u32, max_dim: u32) -> Result<u16> {
    if max_dim == 0 {
        bail!("屏幕分辨率宽高必须大于 0");
    }
    if pos >= max_dim {
        return Ok(ABS_MAX_COORD);
    }
    if max_dim == 1 {
        return Ok(0);
    }
    let scaled = (pos as u64 * ABS_MAX_COORD as u64) / (max_dim as u64 - 1);
    Ok(scaled.min(ABS_MAX_COORD as u64) as u16)
}

fn describe_error_code(code: u8) -> &'static str {
    match code {
        0x00 => "成功",
        0xE1 => "串口接收超时 (DEF_CMD_ERR_TIMEOUT)",
        0xE2 => "帧头字节错误 (DEF_CMD_ERR_HEAD)",
        0xE3 => "命令码无效 (DEF_CMD_ERR_CMD)",
        0xE4 => "累加和校验失败 (DEF_CMD_ERR_SUM)",
        0xE5 => "参数错误 (DEF_CMD_ERR_PARA)",
        0xE6 => "命令执行失败 (DEF_CMD_ERR_OPERATE)",
        _ => "未知错误码",
    }
}

pub struct Ch9329Device {
    port: Box<dyn SerialPort>,
    addr: u8,
    timeout: Duration,
}

impl Ch9329Device {
    pub fn open(port_path: &str, baud: u32, addr: u8, timeout: Duration) -> Result<Self> {
        if baud == 0 {
            bail!("串口波特率必须大于 0");
        }
        if timeout.is_zero() {
            bail!("串口响应超时时间必须大于 0ms");
        }
        let read_timeout = timeout.clamp(Duration::from_millis(1), Duration::from_millis(50));
        let mut port = serialport::new(port_path, baud)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(read_timeout)
            .open()
            .with_context(|| format!("打开串口设备失败: {port_path} (baud={baud})"))?;

        // CH343 等 USB 转串口在打开后显式置位 DTR/RTS 并等待片刻，确保首帧通信稳定
        let _ = port.write_data_terminal_ready(true);
        let _ = port.write_request_to_send(true);
        std::thread::sleep(Duration::from_millis(30));
        let _ = port.clear(ClearBuffer::All);

        Ok(Self {
            port,
            addr,
            timeout,
        })
    }

    pub fn get_info(&mut self) -> Result<DeviceInfo> {
        let resp = self.transact(CMD_GET_INFO, &[])?;
        DeviceInfo::from_payload(&resp.data)
    }

    pub fn send_keyboard(&mut self, modifier: u8, keys: [u8; 6]) -> Result<()> {
        let payload = [
            modifier, 0x00, keys[0], keys[1], keys[2], keys[3], keys[4], keys[5],
        ];
        self.transact_status(CMD_SEND_KB_GENERAL_DATA, &payload)
    }

    pub fn release_keyboard(&mut self) -> Result<()> {
        self.send_keyboard(0, [0; 6])
    }

    pub fn send_media(&mut self, mask_bytes: [u8; 3]) -> Result<()> {
        let payload = [0x02, mask_bytes[0], mask_bytes[1], mask_bytes[2]];
        self.transact_status(CMD_SEND_KB_MEDIA_DATA, &payload)
    }

    pub fn release_media(&mut self) -> Result<()> {
        self.send_media([0, 0, 0])
    }

    pub fn send_mouse_rel(&mut self, buttons: u8, dx: i8, dy: i8, wheel: i8) -> Result<()> {
        let payload = [0x01, buttons, dx as u8, dy as u8, wheel as u8];
        self.transact_status(CMD_SEND_MS_REL_DATA, &payload)
    }

    pub fn move_mouse_rel(&mut self, buttons: u8, mut dx: i32, mut dy: i32) -> Result<()> {
        if dx == 0 && dy == 0 {
            return self.send_mouse_rel(buttons, 0, 0, 0);
        }
        while dx != 0 || dy != 0 {
            let sx = dx.clamp(-127, 127) as i8;
            let sy = dy.clamp(-127, 127) as i8;
            self.send_mouse_rel(buttons, sx, sy, 0)?;
            dx -= sx as i32;
            dy -= sy as i32;
        }
        Ok(())
    }

    pub fn scroll_mouse(&mut self, delta: i32) -> Result<()> {
        for step in split_rel_delta(delta) {
            self.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, step)?;
        }
        Ok(())
    }

    pub fn send_mouse_abs(&mut self, buttons: u8, x: u16, y: u16, wheel: i8) -> Result<()> {
        if x > ABS_MAX_COORD || y > ABS_MAX_COORD {
            bail!("绝对坐标超出范围 0..={ABS_MAX_COORD}: ({x}, {y})");
        }
        let [x_lo, x_hi] = x.to_le_bytes();
        let [y_lo, y_hi] = y.to_le_bytes();
        let payload = [0x02, buttons, x_lo, x_hi, y_lo, y_hi, wheel as u8];
        self.transact_status(CMD_SEND_MS_ABS_DATA, &payload)
    }

    /// 依次尽力释放键盘、多媒体和鼠标三类按键，单步失败不阻断其余设备释放
    pub fn release_all(&mut self) -> Result<()> {
        let mut first_err: Option<anyhow::Error> = None;
        for res in [
            self.release_keyboard().context("释放键盘按键失败"),
            self.release_media().context("释放多媒体按键失败"),
            self.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, 0)
                .context("释放鼠标按键失败"),
        ] {
            if let Err(err) = res
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn transact_status(&mut self, cmd: u8, data: &[u8]) -> Result<()> {
        let resp = self.transact(cmd, data)?;
        if let Some(&status) = resp.data.first()
            && status != 0x00
        {
            bail!(
                "设备返回状态失败: 0x{status:02X} ({})",
                describe_error_code(status)
            );
        }
        Ok(())
    }

    fn transact(&mut self, cmd: u8, data: &[u8]) -> Result<ResponseFrame> {
        let frame = build_frame(self.addr, cmd, data)?;
        let _ = self.port.clear(ClearBuffer::Input);
        self.port
            .write_all(&frame)
            .with_context(|| format!("写入串口命令 0x{cmd:02X} 失败"))?;
        self.port.flush().context("刷新串口输出缓冲失败")?;

        let deadline = Instant::now() + self.timeout;
        let mut buf = Vec::with_capacity(64);
        let mut chunk = [0u8; 64];
        let mut bad_checksums = 0usize;

        while Instant::now() < deadline {
            match self.port.read(&mut chunk) {
                Ok(0) => {}
                Ok(n) => {
                    if buf.len() + n > MAX_RX_BUF_LEN {
                        bail!(
                            "串口接收数据超出单次事务缓冲上限 ({MAX_RX_BUF_LEN}B)，疑似波特率或线路异常"
                        );
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(resp) =
                        pop_response_frame(&mut buf, self.addr, cmd, &mut bad_checksums)
                    {
                        let ok_cmd = cmd | 0x80;
                        let err_cmd = cmd | 0xC0;
                        if resp.cmd == ok_cmd {
                            return Ok(resp);
                        }
                        if resp.cmd == err_cmd || (resp.cmd & 0xC0) == 0xC0 {
                            let code = resp.data.first().copied().unwrap_or(0xFF);
                            bail!(
                                "设备拒绝命令 0x{cmd:02X}：响应 0x{:02X}，错误码 0x{code:02X} ({})",
                                resp.cmd,
                                describe_error_code(code)
                            );
                        }
                        bail!(
                            "收到非预期响应命令码：期望 0x{ok_cmd:02X}，实际 0x{:02X}",
                            resp.cmd
                        );
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e).context("读取串口响应失败"),
            }
        }

        if bad_checksums > 0 {
            bail!(
                "等待设备响应超时（命令 0x{cmd:02X}，超时 {}ms，期间丢弃 {bad_checksums} 帧校验失败数据）",
                self.timeout.as_millis()
            );
        }
        bail!(
            "等待设备响应超时（命令 0x{cmd:02X}，超时 {}ms）",
            self.timeout.as_millis()
        )
    }
}

fn addr_matches(expected: u8, actual: u8) -> bool {
    expected == BROADCAST_ADDR || actual == expected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_and_parse_get_info_frame() {
        let frame = build_frame(0x00, CMD_GET_INFO, &[]).unwrap();
        assert_eq!(frame, vec![0x57, 0xAB, 0x00, 0x01, 0x00, 0x03]);

        // 来自 CH9329F 实机抓包
        let mut raw_resp = vec![
            0x57, 0xAB, 0x00, 0x81, 0x08, 0x30, 0x01, 0x01, 0x00, 0x46, 0x00, 0x00, 0x00, 0x03,
        ];
        let mut bad = 0;
        let parsed = pop_response_frame(&mut raw_resp, 0x00, CMD_GET_INFO, &mut bad).unwrap();
        assert_eq!(bad, 0);
        assert_eq!(parsed.cmd, 0x81);
        assert!(raw_resp.is_empty());

        let info = DeviceInfo::from_payload(&parsed.data).unwrap();
        assert_eq!(info.version_raw, 0x30);
        assert!(info.usb_connected);
        assert!(info.num_lock);
        assert!(!info.caps_lock);
        assert!(!info.scroll_lock);
        assert!(info.is_ch9329f);
    }

    #[test]
    fn resync_past_fake_header_and_large_len_noise() {
        // 前置噪声包含大 LEN=255 伪帧头、撞上合法 cmd/addr 但 LEN=50 的未完伪帧头以及校验错伪帧，后紧跟真实 7 字节 ACK
        let mut stream = vec![
            0x00, 0x57, 0xAB, 0x99, 0x99, 0xFF, // 非法 cmd/addr + LEN=255 伪帧头
            0x57, 0xAB, 0x00, 0x82, 0x32, 0x00, // 合法 cmd/addr + LEN=50 的截断伪帧头
            0x57, 0xAB, 0x00, 0x82, 0x01, 0x00, 0xFF, // 校验失败伪帧
            0x57, 0xAB, 0x00, 0x82, 0x01, 0x00, 0x85, // 真实有效 ACK 帧
        ];
        let mut bad = 0;
        let parsed =
            pop_response_frame(&mut stream, 0x00, CMD_SEND_KB_GENERAL_DATA, &mut bad).unwrap();
        assert_eq!(bad, 1);
        assert_eq!(parsed.cmd, 0x82);
        assert_eq!(parsed.data, vec![0x00]);
        assert!(stream.is_empty());
    }

    #[test]
    fn open_rejects_zero_baud_and_zero_timeout() {
        assert!(Ch9329Device::open("/dev/null", 0, 0, Duration::from_millis(100)).is_err());
        assert!(Ch9329Device::open("/dev/null", 9600, 0, Duration::ZERO).is_err());
    }

    #[test]
    fn address_matching_respects_broadcast() {
        assert!(addr_matches(0x00, 0x00));
        assert!(!addr_matches(0x00, 0x01));
        assert!(addr_matches(BROADCAST_ADDR, 0x01));
    }

    #[test]
    fn split_relative_delta_bounds() {
        assert_eq!(split_rel_delta(0), vec![0]);
        assert_eq!(split_rel_delta(300), vec![127, 127, 46]);
        assert_eq!(split_rel_delta(-260), vec![-127, -127, -6]);
    }

    #[test]
    fn scale_absolute_coordinates() {
        assert_eq!(scale_abs_coord(0, 1920).unwrap(), 0);
        assert_eq!(scale_abs_coord(1919, 1920).unwrap(), 4095);
        assert_eq!(scale_abs_coord(1920, 1920).unwrap(), 4095);
        assert_eq!(scale_abs_coord(960, 1920).unwrap(), 2048);
        assert!(scale_abs_coord(10, 0).is_err());
    }
}
