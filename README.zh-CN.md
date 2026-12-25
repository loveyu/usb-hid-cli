# usb-hid-cli

[English](README.md)

基于 Rust 开发的命令行工具，支持本地 Token 授权校验，用于通过串口控制南京沁恒 **WCH CH9329 / CH9329F** USB 键鼠模拟设备（`WCH UART TO KB-MS_V2.0`，`1a86:e12a`）。

## 功能特性

- **硬件级 USB HID 模拟**：采用 CH9329 / CH9329F 标准协议模式（`0x57 0xAB` 帧格式），经串口直接触发物理级键盘与鼠标输入。
- **本地 Token 授权**：所有访问或触发硬件设备的命令必须通过 `--token` 或环境变量 `USB_HID_TOKEN` 校验。配置文件（Unix 权限 `0600`）仅保存 Token 的 SHA-256 哈希，不落盘明文，校验采用常量时间比对。
- **键盘与多媒体模拟**：支持单键、组合键（如 `ctrl+c`、`ctrl+shift+t`、`alt+f4`、`win+r`）、US 布局 ASCII 文本输入，以及常用多媒体键（`volup`、`voldown`、`mute`、`playpause`、`next`、`prev`、`stop`）。
- **鼠标模拟**：支持相对移动（大位移自动分片）、绝对定位（原始 `0..=4095` 或按 `--width`/`--height` 屏幕分辨率换算）、左/右/中/侧键单击与双击、按下/松开拖拽以及滚轮滚动。
- **一键释放**：`release` 命令可立即松开所有键盘、多媒体与鼠标按键，防止卡键。

## 构建

```bash
cargo build --release
```

编译产物位于 `target/release/usb-hid-cli`。

## 快速开始

1. 查看本机串口设备：

```bash
usb-hid-cli ports
```

2. 初始化配置并生成首个授权 Token（默认配置路径为 `~/.config/usb-hid-cli/config.toml`）：

```bash
usb-hid-cli init --port /dev/ttyACM0 --baud 9600
```

请妥善保存终端仅打印一次的 `uhid_...` 明文 Token。

3. 设置环境变量（或在每条命令中传入 `--token <TOKEN>`）并查询设备状态：

```bash
export USB_HID_TOKEN="uhid_..."
usb-hid-cli info
```

## 常用命令示例

```bash
# 按键与组合键 / 多媒体键
usb-hid-cli key enter
usb-hid-cli key ctrl+c
usb-hid-cli key ctrl+shift+t
usb-hid-cli key volup

# 键入 ASCII 文本（可选结尾自动回车）
usb-hid-cli type "hello world" --enter

# 鼠标相对移动与滚轮（支持负数）
usb-hid-cli mouse move 120 -40
usb-hid-cli mouse scroll -3

# 鼠标绝对定位（0..=4095 或按屏幕像素自动换算）
usb-hid-cli mouse move-abs 2048 2048
usb-hid-cli mouse move-abs 960 540 --width 1920 --height 1080

# 鼠标点击 / 双击 / 拖拽
usb-hid-cli mouse click left
usb-hid-cli mouse click left --double
usb-hid-cli mouse click right
usb-hid-cli mouse drag 200 0
# 或分步拖拽（移动时传入 --button 以保持按下状态）
usb-hid-cli mouse down left
usb-hid-cli mouse move 200 0 --button left
usb-hid-cli mouse up

# 释放所有按键与鼠标键
usb-hid-cli release
```

## Token 管理

```bash
# 新增 Token（明文仅显示一次）
usb-hid-cli token create --name automation

# 查看已配置的 Token（仅显示名称与 SHA-256 前缀）
usb-hid-cli token list

# 按名称吊销 Token
usb-hid-cli token revoke automation
```

## Linux 串口权限配置

Linux 下 `/dev/ttyACM0` 默认归属 `root:dialout`。可将当前用户加入 `dialout` 组（重新登录后生效）：

```bash
sudo usermod -aG dialout "$USER"
```

或为 WCH CH343 串口模块（`1a86:55d3`）添加 udev 规则（如 `/etc/udev/rules.d/99-wch-hid-serial.rules`）：

```udev
SUBSYSTEM=="tty", ATTRS{idVendor}=="1a86", ATTRS{idProduct}=="55d3", MODE="0660", GROUP="plugdev"
```

然后执行 `sudo udevadm control --reload-rules && sudo udevadm trigger` 使其立即生效。

## 许可证

MIT
