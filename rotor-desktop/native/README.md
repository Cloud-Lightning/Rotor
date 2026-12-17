# 小转 Rotor —— 无线串口与 CAN-FD 调试上位机

基于 **Rust + GPUI** 构建的高性能桌面调试工作台，支持有线串口、UDP 无线调试（配合 ESP32-C5 无线调试器）与 TCP 联调，内置实时波形绘制、CAN / CAN-FD 报文分析、DBC 物理量解码、本地 MCP AI 遥控桥接与无线/有线固件升级。

## 核心特性

- **双布局工作台**：一键切换「串口调试」与「CAN 分析」，支持多波形图、数值表与 CAN 报文表自由拖拽/分屏。
- **自有开放协议**：
  - `自动识别`（Auto）：同时兼容 `A5 5A` 二进制浮点帧与 `TXT` 逗号分隔文本行。
  - `A5 5A`：帧头 `0xA5 0x5A` + 通道数/长度 + `float32 LE` + 校验和，高吞吐无歧义。
  - `TXT`：纯文本数值流（如 `1.23,4.56,-0.78\r\n`）。
- **CAN / CAN-FD 深度分析**：
  - 支持最高 **64 字节 CAN-FD + BRS** 报文捕获（微秒级时间戳、按 ID 汇总、频率/周期统计、变化字节蓝底高亮）。
  - 支持标准 `.dbc` 文件导入、信号一键入波，以及无 DBC 时的**字节 / 位域**日历网格交互解码。
- **本地 MCP 桥接（Model Context Protocol）**：
  - Rotor 启动时仅在 `127.0.0.1:0` 动态分配空闲回环端口（零端口冲突、外网不可达），每次生成 32 位随机 Token 并拦截带 `Origin` 的浏览器跨域请求。
  - 配合标准 `stdio` 桥接脚本 [mcp/rotor_mcp.py](mcp/rotor_mcp.py)，可让 AI 直接读取波形/CAN 物理量、切换布局、连接设备与导入 DBC；默认关闭远程指令发送，需在设置页手动开启「允许发送指令」。

## 编译与运行（Windows）

```powershell
# 运行单元测试
cargo +stable test --no-fail-fast

# 编译发布版
cargo +stable build --release
```

## MCP 客户端接入示例

在支持 MCP 的客户端（如 `mcp_config.json`）中添加：

```json
{
  "mcpServers": {
    "rotor": {
      "command": "python",
      "args": ["<仓库路径>/native/mcp/rotor_mcp.py"]
    }
  }
}
```

## 开源协议

本项目基于 [GNU GPL-3.0 License](LICENSE) 开源。
