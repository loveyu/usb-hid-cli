mod ch9329;
mod config;
mod keymap;

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serialport::SerialPortType;

use crate::ch9329::{
    Ch9329Device, MOUSE_BTN_BACK, MOUSE_BTN_FORWARD, MOUSE_BTN_LEFT, MOUSE_BTN_MIDDLE,
    MOUSE_BTN_NONE, MOUSE_BTN_RIGHT, scale_abs_coord,
};
use crate::config::{AppConfig, default_config_path};
use crate::keymap::{KeyAction, parse_key_combo, text_to_hid_strokes};

#[derive(Debug, Parser)]
#[command(
    name = "usb-hid-cli",
    version,
    about = "通过命令行和 Token 授权控制 WCH CH9329/CH9329F USB 键鼠模拟设备"
)]
struct Cli {
    /// 配置文件路径（默认 ~/.config/usb-hid-cli/config.toml）
    #[arg(short = 'c', long, env = "USB_HID_CONFIG", global = true)]
    config: Option<PathBuf>,

    /// 授权 Token（建议优先通过环境变量 USB_HID_TOKEN 传入，避免明文留存在命令行历史或进程参数中）
    #[arg(short = 't', long, env = "USB_HID_TOKEN", global = true)]
    token: Option<String>,

    /// 串口设备路径（覆盖配置文件中的 port）
    #[arg(short = 'p', long, env = "USB_HID_PORT", global = true)]
    port: Option<String>,

    /// 串口波特率（覆盖配置文件中的 baud）
    #[arg(short = 'b', long, env = "USB_HID_BAUD", global = true)]
    baud: Option<u32>,

    /// CH9329 设备地址（默认 0，广播地址 255）
    #[arg(long, env = "USB_HID_ADDR", global = true)]
    addr: Option<u8>,

    /// 串口响应超时时间（毫秒）
    #[arg(long, env = "USB_HID_TIMEOUT_MS", global = true)]
    timeout_ms: Option<u64>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// 初始化配置文件并生成首个授权 Token
    Init {
        /// 覆盖已存在的配置文件
        #[arg(long)]
        force: bool,

        /// 初始 Token 名称
        #[arg(long, default_value = "default")]
        token_name: String,
    },

    /// 管理本地授权 Token
    Token {
        #[command(subcommand)]
        action: TokenCommands,
    },

    /// 列出本机可用串口设备
    Ports,

    /// 查询硬件设备信息（版本、USB 连接与键盘指示灯状态）
    Info,

    /// 模拟按下并释放按键或组合键（如 enter、ctrl+c、ctrl+shift+t、volup）
    Key {
        /// 按键或组合键表达式
        #[arg(allow_hyphen_values = true)]
        combo: String,

        /// 按住时长（毫秒）
        #[arg(long)]
        hold_ms: Option<u64>,
    },

    /// 逐字符模拟键入 ASCII 文本
    Type {
        /// 要输入的文本（US 键盘 ASCII 字符）
        #[arg(allow_hyphen_values = true)]
        text: String,

        /// 输入完成后额外按一次 Enter
        #[arg(long)]
        enter: bool,

        /// 每个字符按住时长（毫秒）
        #[arg(long)]
        hold_ms: Option<u64>,

        /// 字符间隔时长（毫秒）
        #[arg(long)]
        gap_ms: Option<u64>,
    },

    /// 模拟鼠标移动、点击、拖拽与滚轮
    Mouse {
        #[command(subcommand)]
        action: MouseCommands,
    },

    /// 立即释放所有键盘、多媒体与鼠标按键
    Release,
}

#[derive(Debug, Subcommand)]
enum TokenCommands {
    /// 创建一个新的授权 Token（明文仅打印一次）
    Create {
        /// Token 名称（用于识别与吊销）
        #[arg(short = 'n', long)]
        name: String,
    },

    /// 列出已配置的授权 Token（不显示明文）
    List,

    /// 吊销并删除指定名称的 Token
    Revoke {
        /// 要吊销的 Token 名称
        name: String,
    },
}

#[derive(Debug, Subcommand)]
enum MouseCommands {
    /// 相对移动鼠标指针（大位移会自动拆分为多个 HID 报文；可指定 --button 保持按下移动）
    Move {
        /// X 轴相对位移（正向右，负向左）
        #[arg(allow_hyphen_values = true)]
        dx: i32,

        /// Y 轴相对位移（正向下，负向上）
        #[arg(allow_hyphen_values = true)]
        dy: i32,

        /// 移动期间保持按下的鼠标按键（用于配合 down/up 拖拽）
        #[arg(long, value_enum)]
        button: Option<MouseButton>,
    },

    /// 绝对坐标移动鼠标（默认 0..=4095；提供 --width/--height 时按屏幕像素换算）
    MoveAbs {
        /// X 坐标（像素或 0..=4095 原始坐标）
        x: u32,

        /// Y 坐标（像素或 0..=4095 原始坐标）
        y: u32,

        /// 屏幕像素宽度（与 --height 同时指定）
        #[arg(long)]
        width: Option<u32>,

        /// 屏幕像素高度（与 --width 同时指定）
        #[arg(long)]
        height: Option<u32>,

        /// 移动期间保持按下的鼠标按键
        #[arg(long, value_enum)]
        button: Option<MouseButton>,
    },

    /// 一步完成相对拖拽（按下指定按键 -> 相对移动 -> 松开按键）
    Drag {
        /// X 轴相对位移（正向右，负向左）
        #[arg(allow_hyphen_values = true)]
        dx: i32,

        /// Y 轴相对位移（正向下，负向上）
        #[arg(allow_hyphen_values = true)]
        dy: i32,

        /// 拖拽使用的鼠标按键（默认 left）
        #[arg(long, value_enum, default_value_t = MouseButton::Left)]
        button: MouseButton,

        /// 按下后开始移动前的停顿时长（毫秒）
        #[arg(long)]
        hold_ms: Option<u64>,
    },

    /// 模拟鼠标点击或双击
    Click {
        /// 鼠标按键（默认 left）
        #[arg(value_enum, default_value_t = MouseButton::Left)]
        button: MouseButton,

        /// 双击
        #[arg(long)]
        double: bool,

        /// 按住时长（毫秒）
        #[arg(long)]
        hold_ms: Option<u64>,
    },

    /// 按下指定鼠标按键（保持按下状态；若需分步拖拽请搭配 `mouse move --button <键>` 与 `mouse up`）
    Down {
        #[arg(value_enum, default_value_t = MouseButton::Left)]
        button: MouseButton,
    },

    /// 松开所有鼠标按键
    Up,

    /// 模拟鼠标滚轮滚动（正数向上，负数向下）
    Scroll {
        /// 滚轮步进值
        #[arg(allow_hyphen_values = true)]
        delta: i32,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl MouseButton {
    fn mask(self) -> u8 {
        match self {
            MouseButton::Left => MOUSE_BTN_LEFT,
            MouseButton::Right => MOUSE_BTN_RIGHT,
            MouseButton::Middle => MOUSE_BTN_MIDDLE,
            MouseButton::Back => MOUSE_BTN_BACK,
            MouseButton::Forward => MOUSE_BTN_FORWARD,
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg_path = match &cli.config {
        Some(p) => p.clone(),
        None => default_config_path()?,
    };

    match &cli.command {
        Commands::Init { force, token_name } => handle_init(&cli, &cfg_path, *force, token_name),
        Commands::Token { action } => handle_token(&cfg_path, action),
        Commands::Ports => handle_ports(),
        Commands::Info => {
            let (mut dev, _cfg) = authorize_and_open(&cli, &cfg_path)?;
            let info = dev.get_info()?;
            println!(
                "芯片型号: {}",
                if info.is_ch9329f {
                    "CH9329F (High-Speed)"
                } else {
                    "CH9329"
                }
            );
            println!("固件版本: {}", info.version_string());
            println!(
                "USB 状态: {}",
                if info.usb_connected {
                    "已连接"
                } else {
                    "未连接"
                }
            );
            println!(
                "键盘指示灯: NumLock={}, CapsLock={}, ScrollLock={}",
                on_off(info.num_lock),
                on_off(info.caps_lock),
                on_off(info.scroll_lock)
            );
            Ok(())
        }
        Commands::Key { combo, hold_ms } => {
            let action = parse_key_combo(combo)?;
            let (mut dev, cfg) = authorize_and_open(&cli, &cfg_path)?;
            let hold = Duration::from_millis(hold_ms.unwrap_or(cfg.key_hold_ms));
            trigger_key_action(&mut dev, &action, hold)
        }
        Commands::Type {
            text,
            enter,
            hold_ms,
            gap_ms,
        } => {
            // 先完整校验所有字符并折叠 CRLF，避免输入到一半因不支持的字符中断
            let strokes = text_to_hid_strokes(text, *enter)?;

            let (mut dev, cfg) = authorize_and_open(&cli, &cfg_path)?;
            let hold = Duration::from_millis(hold_ms.unwrap_or(cfg.key_hold_ms));
            let gap = Duration::from_millis(gap_ms.unwrap_or(cfg.key_gap_ms));
            let total = strokes.len();

            for (idx, (modifier, code)) in strokes.into_iter().enumerate() {
                if let Err(err) = dev.send_keyboard(modifier, [code, 0, 0, 0, 0, 0]) {
                    let _ = dev.release_keyboard();
                    return Err(err);
                }
                if !hold.is_zero() {
                    thread::sleep(hold);
                }
                dev.release_keyboard()?;
                if !gap.is_zero() && idx + 1 < total {
                    thread::sleep(gap);
                }
            }
            Ok(())
        }
        Commands::Mouse { action } => {
            let (mut dev, cfg) = authorize_and_open(&cli, &cfg_path)?;
            handle_mouse(&mut dev, &cfg, action)
        }
        Commands::Release => {
            let (mut dev, _cfg) = authorize_and_open(&cli, &cfg_path)?;
            dev.release_all()
        }
    }
}

fn handle_init(cli: &Cli, cfg_path: &Path, force: bool, token_name: &str) -> Result<()> {
    // 使用 symlink_metadata 检查路径存在性，避免悬空符号链接绕过防覆写保护
    if cfg_path.symlink_metadata().is_ok() && !force {
        bail!(
            "配置文件已存在: {}（如需重新初始化请追加 --force）",
            cfg_path.display()
        );
    }

    let mut cfg = AppConfig::default();
    if let Some(port) = &cli.port {
        cfg.port = port.clone();
    }
    if let Some(baud) = cli.baud {
        cfg.baud = baud;
    }
    if let Some(addr) = cli.addr {
        cfg.addr = addr;
    }
    if let Some(timeout_ms) = cli.timeout_ms {
        cfg.timeout_ms = timeout_ms;
    }

    let raw_token = cfg.add_token(token_name)?;
    cfg.save(cfg_path)?;

    println!("已初始化配置: {}", cfg_path.display());
    println!(
        "默认串口: {} ({} bps, addr=0x{:02X})",
        cfg.port, cfg.baud, cfg.addr
    );
    println!("授权 Token（{token_name}，仅本次明文展示，请妥善保存）:");
    println!("{raw_token}");
    Ok(())
}

fn handle_token(cfg_path: &Path, action: &TokenCommands) -> Result<()> {
    let mut cfg = AppConfig::load(cfg_path)?;
    match action {
        TokenCommands::Create { name } => {
            let raw = cfg.add_token(name)?;
            cfg.save(cfg_path)?;
            println!("已创建授权 Token（{name}，仅本次明文展示，请妥善保存）:");
            println!("{raw}");
        }
        TokenCommands::List => {
            if cfg.tokens.is_empty() {
                println!("当前未配置任何授权 Token。");
            } else {
                for entry in &cfg.tokens {
                    let prefix: String = entry.sha256.chars().take(12).collect();
                    println!("{}\tsha256:{}...", entry.name, prefix);
                }
            }
        }
        TokenCommands::Revoke { name } => {
            cfg.revoke_token(name)?;
            cfg.save(cfg_path)?;
            println!("已吊销 Token: {name}");
        }
    }
    Ok(())
}

fn handle_ports() -> Result<()> {
    let ports = serialport::available_ports().context("枚举本机串口设备失败")?;
    if ports.is_empty() {
        println!("未检测到可用串口设备。");
        return Ok(());
    }
    for p in ports {
        match p.port_type {
            SerialPortType::UsbPort(usb) => {
                let product = usb.product.unwrap_or_else(|| "Unknown".to_string());
                let serial = usb.serial_number.unwrap_or_else(|| "-".to_string());
                println!(
                    "{}\tUSB {:04x}:{:04x}\t{}\tSN={}",
                    p.port_name, usb.vid, usb.pid, product, serial
                );
            }
            other => {
                println!("{}\t{:?}", p.port_name, other);
            }
        }
    }
    Ok(())
}

fn handle_mouse(dev: &mut Ch9329Device, cfg: &AppConfig, action: &MouseCommands) -> Result<()> {
    match action {
        MouseCommands::Move { dx, dy, button } => {
            let mask = button.map(MouseButton::mask).unwrap_or(MOUSE_BTN_NONE);
            dev.move_mouse_rel(mask, *dx, *dy)
        }
        MouseCommands::MoveAbs {
            x,
            y,
            width,
            height,
            button,
        } => {
            let (abs_x, abs_y) = match (width, height) {
                (Some(w), Some(h)) => (scale_abs_coord(*x, *w)?, scale_abs_coord(*y, *h)?),
                (None, None) => {
                    if *x > ch9329::ABS_MAX_COORD as u32 || *y > ch9329::ABS_MAX_COORD as u32 {
                        bail!(
                            "未提供 --width/--height 时，绝对坐标需在 0..={} 范围内",
                            ch9329::ABS_MAX_COORD
                        );
                    }
                    (*x as u16, *y as u16)
                }
                _ => bail!("--width 与 --height 必须同时指定"),
            };
            let mask = button.map(MouseButton::mask).unwrap_or(MOUSE_BTN_NONE);
            dev.send_mouse_abs(mask, abs_x, abs_y, 0)
        }
        MouseCommands::Drag {
            dx,
            dy,
            button,
            hold_ms,
        } => {
            let mask = button.mask();
            let hold = Duration::from_millis(hold_ms.unwrap_or(cfg.key_hold_ms));
            if let Err(err) = dev.send_mouse_rel(mask, 0, 0, 0) {
                let _ = dev.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, 0);
                return Err(err);
            }
            if !hold.is_zero() {
                thread::sleep(hold);
            }
            let move_res = dev.move_mouse_rel(mask, *dx, *dy);
            let up_res = dev.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, 0);
            move_res?;
            up_res
        }
        MouseCommands::Click {
            button,
            double,
            hold_ms,
        } => {
            let hold = Duration::from_millis(hold_ms.unwrap_or(cfg.key_hold_ms));
            let gap = Duration::from_millis(cfg.key_gap_ms);
            let clicks = if *double { 2 } else { 1 };
            for i in 0..clicks {
                if let Err(err) = dev.send_mouse_rel(button.mask(), 0, 0, 0) {
                    let _ = dev.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, 0);
                    return Err(err);
                }
                if !hold.is_zero() {
                    thread::sleep(hold);
                }
                dev.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, 0)?;
                if i + 1 < clicks && !gap.is_zero() {
                    thread::sleep(gap);
                }
            }
            Ok(())
        }
        MouseCommands::Down { button } => dev.send_mouse_rel(button.mask(), 0, 0, 0),
        MouseCommands::Up => dev.send_mouse_rel(MOUSE_BTN_NONE, 0, 0, 0),
        MouseCommands::Scroll { delta } => dev.scroll_mouse(*delta),
    }
}

fn trigger_key_action(dev: &mut Ch9329Device, action: &KeyAction, hold: Duration) -> Result<()> {
    match action {
        KeyAction::Standard { modifier, keys } => {
            if let Err(err) = dev.send_keyboard(*modifier, *keys) {
                let _ = dev.release_keyboard();
                return Err(err);
            }
            if !hold.is_zero() {
                thread::sleep(hold);
            }
            dev.release_keyboard()
        }
        KeyAction::Media(mask) => {
            if let Err(err) = dev.send_media(*mask) {
                let _ = dev.release_media();
                return Err(err);
            }
            if !hold.is_zero() {
                thread::sleep(hold);
            }
            dev.release_media()
        }
    }
}

/// 统一授权与设备打开入口：所有硬件命令均先完成 Token 校验
fn authorize_and_open(cli: &Cli, cfg_path: &Path) -> Result<(Ch9329Device, AppConfig)> {
    let cfg = AppConfig::load(cfg_path)?;
    let _token_name = cfg.authorize(cli.token.as_deref())?;

    let port = cli.port.as_deref().unwrap_or(&cfg.port);
    let baud = cli.baud.unwrap_or(cfg.baud);
    let addr = cli.addr.unwrap_or(cfg.addr);
    let timeout = Duration::from_millis(cli.timeout_ms.unwrap_or(cfg.timeout_ms));

    let dev = Ch9329Device::open(port, baud, addr, timeout)?;
    Ok((dev, cfg))
}

fn on_off(flag: bool) -> &'static str {
    if flag { "ON" } else { "OFF" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mouse_drag_and_move_with_button() {
        let cli = Cli::try_parse_from(["usb-hid-cli", "mouse", "drag", "200", "-50"]).unwrap();
        match cli.command {
            Commands::Mouse {
                action:
                    MouseCommands::Drag {
                        dx,
                        dy,
                        button,
                        hold_ms,
                    },
            } => {
                assert_eq!(dx, 200);
                assert_eq!(dy, -50);
                assert_eq!(button, MouseButton::Left);
                assert_eq!(hold_ms, None);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli2 = Cli::try_parse_from([
            "usb-hid-cli",
            "mouse",
            "move",
            "100",
            "0",
            "--button",
            "left",
        ])
        .unwrap();
        match cli2.command {
            Commands::Mouse {
                action: MouseCommands::Move { dx, dy, button },
            } => {
                assert_eq!(dx, 100);
                assert_eq!(dy, 0);
                assert_eq!(button, Some(MouseButton::Left));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn init_refuses_to_overwrite_dangling_symlink_without_force() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nonexistent.toml");
        let link = dir.path().join("config.toml");
        symlink(&target, &link).unwrap();

        let cli = Cli::try_parse_from(["usb-hid-cli", "init"]).unwrap();
        assert!(handle_init(&cli, &link, false, "default").is_err());
    }

    #[test]
    fn parse_hyphen_key_and_type_text() {
        let cli_key = Cli::try_parse_from(["usb-hid-cli", "key", "-"]).unwrap();
        match cli_key.command {
            Commands::Key { combo, .. } => assert_eq!(combo, "-"),
            other => panic!("unexpected command: {other:?}"),
        }

        let cli_type = Cli::try_parse_from(["usb-hid-cli", "type", "-100"]).unwrap();
        match cli_type.command {
            Commands::Type { text, .. } => assert_eq!(text, "-100"),
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
