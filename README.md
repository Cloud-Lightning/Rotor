# Rotor · 高性能无线串口与 CAN-FD 调试工作台 (`v1.0.0`)

<p align="left">
  <img src="https://img.shields.io/badge/Version-v1.0.0-2563eb?style=flat-square" alt="Version">
  <img src="https://img.shields.io/badge/Rust-GPUI_Native-ea580c?style=flat-square&logo=rust" alt="Rust GPUI">
  <img src="https://img.shields.io/badge/Platform-Windows_x64-0ea5e9?style=flat-square&logo=windows" alt="Windows x64">
  <img src="https://img.shields.io/badge/CAN--FD-64B_%2B_BRS-059669?style=flat-square" alt="CAN-FD 64B">
  <img src="https://img.shields.io/badge/MCP-Local_AI_Bridge-7c3aed?style=flat-square" alt="MCP">
  <img src="https://img.shields.io/badge/License-GPL--3.0-2563eb?style=flat-square" alt="GPL-3.0 License">
</p>

**Rotor** 是面向机器人、电机驱动与汽车总线调试打造的原生桌面上位机（基于 Rust + GPUI），与 **ESP32-C5 无线调试器** 配合，支持 2.4G / 5G 双频无线 UDP 透传、有线串口 / TCP、64 字节 CAN-FD + BRS、标准 `.dbc` 解析与位域抠取、ESP32-C5 硬件 ID 范围滤波，以及本地安全 MCP AI 桥接。

- **项目展示与直链下载页**：[Rotor-Web (GitHub Pages)](https://cloud-lightning.github.io/Rotor-Web/)
- **Releases 二进制下载**：[Rotor v1.0.0 Releases](https://github.com/Cloud-Lightning/Rotor/releases/tag/v1.0.0)
- **配套硬件固件仓库**：[WirelessSerial_ESP32C5 (ESP32-C5)](https://github.com/Cloud-Lightning/WirelessSerial_ESP32C5) · [Clight (底层驱动框架)](https://github.com/Cloud-Lightning/Clight)

---

## 核心特性

- **高速实时波形与多协议透传**：支持有线串口、UDP、TCP 三通道，内置 `AUTO` 自动识别、`A5 5A` 定长二进制与 `TXT` 文本解析，支持多通道缩放、隐藏/删除与 CSV 录制回放。
- **64 字节 CAN-FD + BRS & DBC 解码**：支持经典 CAN 与 64B CAN-FD + BRS，支持导入 `.dbc` 一键入波，也支持无 DBC 时通过 64 字节日历选择器手动抠取 `1b~32b` 位域 / `LE` / `BE` / 任意倍率。
- **ESP32-C5 硬件 ID 范围滤波**：在上位机端直接配置 C5 的 11-bit / 29-bit 硬件滤波区间，高负载汽车总线下从外设层拦截无关报文。
- **无线 Web 配置与 OTA 升级**：在上位机「固件」页即可读取/下发 C5 Wi-Fi 频段（2.4G / 5G）、波特率、CAN-FD / BRS 参数并无线推送 `.bin` OTA。
- **本地 MCP AI 桥接**：内置受随机 Bearer Token 与 `Origin` 校验保护的 `127.0.0.1` 回环 MCP 服务（`rotor-desktop/native/mcp/rotor_mcp.py`），可让 AI 助手实时读取波形/CAN 汇总并协助操作工作台。

---

## 仓库目录结构

```text
Rotor/
├── rotor-desktop/
│   ├── native/          # Rotor 桌面端 Rust/GPUI 完整源码与 MCP 桥接脚本
│   ├── installer/       # Windows Setup 安装包构建工程
│   └── android-viewer/  # 安卓伴侣端查看器源码
├── test-assets/
│   ├── h7-firmware/     # STM32H7 三路并发测试固件 (.bin) 与烧录说明
│   └── dbc/             # 配套 DBC 测试协议 (五连杆 64B / 32 ID 压测 / MIT)
├── docs/                # 完整操作手册 (Markdown 与 PDF)
├── LICENSE              # GPL-3.0 开源协议
└── README.md
```

---

## 快速下载与使用

前往 [Releases v1.0.0](https://github.com/Cloud-Lightning/Rotor/releases/tag/v1.0.0) 或 [Rotor-Web 下载页](https://cloud-lightning.github.io/Rotor-Web/) 下载：

| 文件名 | 说明 |
| :--- | :--- |
| `Rotor-v1.0.0-win64-portable.exe` | **便携版**：免安装，下载后双击直接运行 |
| `Rotor-v1.0.0-win64-setup.exe` | **安装版**：自动安装到 `%LOCALAPPDATA%\Programs\Rotor` 并创建桌面/开始菜单快捷方式 |
| `H7-CANFD-Test-v1.0.0.bin` | STM32H7 CAN-FD + 串口三路并发测试固件（烧录至 `0x08000000`） |
| `wheelleg_64b_demo.dbc` 等 | 配套 64B CAN-FD / 32 ID 压测 DBC 协议文件 |

详细接线、按键切模式与上位机操作步骤请阅读：
- [Rotor 上位机完整操作手册 (Markdown)](docs/Rotor_上位机完整操作手册.md)
- [Rotor 上位机完整操作手册 (PDF)](docs/Rotor_上位机完整操作手册.pdf)

---

## 从源码编译（Windows）

环境要求：Rust stable toolchain（MSVC）与 Python 3（仅 MCP 脚本需要）。

```bash
git clone https://github.com/Cloud-Lightning/Rotor.git
cd Rotor/rotor-desktop/native
cargo build --release
```

编译产物位于 `rotor-desktop/native/target/release/rotor.exe`。
