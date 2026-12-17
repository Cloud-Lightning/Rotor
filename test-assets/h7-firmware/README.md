# STM32H7 CAN-FD + 串口三路并发测试固件 (`v1.0.0`)

本固件用于搭配 **ESP32-C5 无线调试器** 与 **Rotor 上位机** 进行实机联调与压力测试。烧录后无需额外配置，上电即可同时输出 4 路 64 字节 CAN-FD + BRS 报文与有线/无线串口波形。

## 1. 固件文件
- `H7-CANFD-Test-v1.0.0.bin`：STM32H723VG (MC02 开发板) 完整可执行镜像，烧录起始地址 `0x08000000`。

## 2. 烧录方法（任选其一）
1. **STM32CubeProgrammer（推荐）**：
   - 连接 DAPLink / ST-Link / J-Link 到 H7 SWD 接口。
   - 打开 STM32CubeProgrammer，选择 **Connect**。
   - 选择 `H7-CANFD-Test-v1.0.0.bin`，Download address 填 `0x08000000`，勾选 **Verify programming** 与 **Run after programming**，点击 **Start Programming**。
2. **命令行 (`STM32_Programmer_CLI`)**：
   ```bash
   STM32_Programmer_CLI -c port=SWD -w H7-CANFD-Test-v1.0.0.bin 0x08000000 -v -rst
   ```
3. **OpenOCD (DAPLink)**：
   ```bash
   openocd -f interface/cmsis-dap.cfg -f target/stm32h7x.cfg -c "program H7-CANFD-Test-v1.0.0.bin 0x08000000 verify reset exit"
   ```

## 3. 硬件接线（MC02）
| H7 外设 / 引脚 | 连接目标 | 用途 | 速率 / 协议 |
| :--- | :--- | :--- | :--- |
| `FDCAN2` | ESP32-C5 CAN 收发器 (`CANH/CANL`) | 无线 CAN-FD 遥测 | 1M / 5M BRS，4 路 ID × 64B |
| `USART10` (`PE2=RX`, `PE3=TX`) | ESP32-C5 串口 | 无线串口遥测 | `921600 bps` |
| `UART7` (`PE7=RX`, `PE8=TX`) | DAPLink 有线串口 | 有线直连对照测试 | `921600 bps` |

## 4. 按键切换 3 种串口输出格式
按下 MC02 板载 `KEY` 按键（`PA15`），可循环切换串口波形格式，板载 `RGB` 灯（`PA7`）同步指示当前模式：
- **蓝色（默认）**：`A5 5A` 帧头 + 4× float + 累加和校验（23B）
- **绿色（按 1 下）**：`TXT` 文本波形（`a,b,c,d\r\n`）
- **紫色（按 2 下）**：纯原始 8B 定长二进制（4× int16 LE ×1000，无帧头帧尾）
