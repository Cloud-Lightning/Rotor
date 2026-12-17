#!/usr/bin/env python3
"""Standard stdio MCP bridge for Rotor desktop app."""

import json
import os
from pathlib import Path
import sys
import urllib.error
import urllib.request


TOOLS = [
    {
        "name": "get_status",
        "description": "读取 Rotor 上位机当前连接状态、布局模式、波形协议、样本数、收发字节数、CAN 统计与本地 MCP 端口。",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "list_ports",
        "description": "扫描当前电脑上可用的 COM 串口列表。",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "connect_serial",
        "description": "让 Rotor 连接指定串口。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "port": {"type": "string", "description": "串口号，例如 COM7"},
                "baud": {"type": "integer", "description": "波特率，例如 921600"},
            },
            "required": ["port"],
        },
    },
    {
        "name": "connect_udp",
        "description": "让 Rotor 连接 ESP32-C5 无线调试器（UDP 串口 + CAN）。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "host": {"type": "string", "description": "设备 IP，例如 192.168.137.11"},
                "remote_port": {"type": "integer", "description": "设备端口，默认 1342"},
                "local_port": {"type": "integer", "description": "电脑串口监听端口，默认 1340"},
                "can_port": {"type": "integer", "description": "电脑 CAN 监听端口，0 表示关闭，默认 1343"},
            },
            "required": ["host"],
        },
    },
    {
        "name": "disconnect",
        "description": "断开 Rotor 当前串口/UDP/TCP 连接。",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "set_layout",
        "description": "切换 Rotor 工作台布局：serial（串口调试）或 can（CAN 分析）。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "layout": {"type": "string", "enum": ["serial", "can"]},
            },
            "required": ["layout"],
        },
    },
    {
        "name": "set_protocol",
        "description": "切换串口波形解析协议：auto（自动识别）、a55a（A5 5A）、txt（TXT）。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "protocol": {"type": "string", "enum": ["auto", "a55a", "txt"]},
            },
            "required": ["protocol"],
        },
    },
    {
        "name": "get_channels",
        "description": "读取当前波形通道名称与最新采样值。",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "get_can_summary",
        "description": "读取当前 CAN 报文表按 ID 汇总的数据（帧数、频率、周期、最新 HEX 载荷与 DBC 解码物理量）。",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "import_dbc",
        "description": "导入指定路径的 .dbc 协议文件到 Rotor CAN 分析器。",
        "inputSchema": {
            "type": "object",
            "properties": {"path": {"type": "string", "description": ".dbc 文件绝对路径"}},
            "required": ["path"],
        },
    },
    {
        "name": "add_dbc_to_wave",
        "description": "将已导入 DBC 中的指定 CAN ID（或全部 ID）信号一键绑定到波形通道。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id_hex": {"type": "string", "description": "可选，十六进制 CAN ID，如 0x101；不填则绑定全部"},
                "bus": {"type": "integer", "description": "总线编号，默认 0"},
                "extended": {"type": "boolean", "description": "是否扩展帧，默认 false"},
            },
        },
    },
    {
        "name": "clear_scope",
        "description": "清空当前波形图与最新值缓存。",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "send_data",
        "description": "通过当前连接向设备发送文本或 HEX 指令（需在 Rotor 设置中开启「允许发送指令」）。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "要发送的文本或十六进制字符串"},
                "hex": {"type": "boolean", "description": "是否按 HEX 发送，默认 false"},
                "ending": {"type": "string", "enum": ["", "LF", "CR", "CRLF"], "description": "文本行尾，默认 LF"},
            },
            "required": ["text"],
        },
    },
]


def runtime_file_path() -> Path:
    custom = os.environ.get("ROTOR_CONFIG_DIR")
    if custom:
        return Path(custom) / "mcp_runtime.json"
    return Path.home() / ".mcu_firmware_tool" / "mcp_runtime.json"


def call_rotor(method: str, params: dict) -> dict:
    rt_path = runtime_file_path()
    if not rt_path.exists():
        return {
            "ok": False,
            "error": f"未检测到运行中的 Rotor 本地 MCP 服务（缺少 {rt_path}）。请先打开 Rotor，并确认设置页「本地 MCP 桥接」已开启。",
        }
    try:
        info = json.loads(rt_path.read_text(encoding="utf-8"))
        port = int(info["port"])
        token = str(info["token"])
    except Exception as exc:
        return {"ok": False, "error": f"读取 mcp_runtime.json 失败: {exc}"}

    body = json.dumps({"method": method, "params": params or {}}, ensure_ascii=False).encode("utf-8")
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/rpc",
        data=body,
        method="POST",
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {token}",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=4.0) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8", errors="replace")
        return {"ok": False, "error": f"HTTP {exc.code}: {raw}"}
    except Exception as exc:
        return {"ok": False, "error": f"无法连接 Rotor 本地 MCP (127.0.0.1:{port}): {exc}"}


def send_rpc(msg: dict) -> None:
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main() -> None:
    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception:
            continue

        req_id = req.get("id")
        method = req.get("method", "")
        params = req.get("params") or {}

        if method == "notifications/initialized" or req_id is None:
            continue

        if method == "initialize":
            send_rpc(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "rotor-mcp", "version": "2.0.0"},
                    },
                }
            )
        elif method == "tools/list":
            send_rpc({"jsonrpc": "2.0", "id": req_id, "result": {"tools": TOOLS}})
        elif method == "tools/call":
            name = params.get("name", "")
            args = params.get("arguments") or {}
            result = call_rotor(name, args)
            is_err = not bool(result.get("ok", True))
            send_rpc(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "content": [
                            {
                                "type": "text",
                                "text": json.dumps(result, ensure_ascii=False, indent=2),
                            }
                        ],
                        "isError": is_err,
                    },
                }
            )
        elif method == "ping":
            send_rpc({"jsonrpc": "2.0", "id": req_id, "result": {}})
        else:
            send_rpc(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"Method not found: {method}"},
                }
            )


if __name__ == "__main__":
    main()
