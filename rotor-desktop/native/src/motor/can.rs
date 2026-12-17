use super::{Fields, protocol::integer};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

pub(super) const MODES: [&str; 3] = ["ANY", "EXACT", "RANGE"];

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Filter {
    pub mode: usize,
    pub first: u32,
    pub last: u32,
    pub ext: bool,
}
fn limit(ext: bool) -> u32 {
    if ext { 0x1fffffff } else { 0x7ff }
}
impl Filter {
    pub fn parse(mode: usize, a: &str, b: &str, ext: bool) -> Result<Self> {
        ensure!(mode < 3, "过滤模式无效");
        let first = if mode == 0 {
            0
        } else {
            integer(a).context("起始 ID 格式错误")?
        };
        let last = match mode {
            0 => limit(ext),
            1 => first,
            _ => integer(b).context("结束 ID 格式错误")?,
        };
        ensure!(
            first <= last && last <= limit(ext),
            "过滤范围无效，最大 0x{:X}",
            limit(ext)
        );
        Ok(Self {
            mode,
            first,
            last,
            ext,
        })
    }
    pub fn command(self) -> String {
        format!(
            "SET_CAN_FILTER:MODE={},START=0x{:X},END=0x{:X},EXT={}",
            MODES[self.mode], self.first, self.last, self.ext as u8
        )
    }
    fn accepts(self, id: u32, ext: bool) -> bool {
        self.mode == 0 || (ext == self.ext && (self.first..=self.last).contains(&id))
    }
}

#[derive(Default)]
pub(super) struct Can {
    pub filter: Filter,
    pub applied: bool,
    pub filter_mode: usize,
    pub filter_ext: bool,
    pub flags: [bool; 4],
    pub values: BTreeMap<&'static str, String>,
}
fn compact(data: &str) -> String {
    data.chars()
        .filter(|c| !c.is_ascii_whitespace() && !"_,;-".contains(*c))
        .collect::<String>()
        .to_ascii_uppercase()
}
fn spaced(data: &str) -> String {
    let raw = compact(data);
    if !raw.is_ascii() || raw.is_empty() {
        return "—".into();
    }
    raw.as_bytes()
        .chunks(2)
        .map(|b| std::str::from_utf8(b).unwrap_or("?"))
        .collect::<Vec<_>>()
        .join(" ")
}
fn flags([fd, brs, ext, rtr]: [bool; 4]) -> String {
    format!(
        "{}{}{}",
        if ext { "E" } else { "S" },
        if rtr {
            "R"
        } else if fd {
            "F"
        } else {
            "-"
        },
        if brs { "B" } else { "-" }
    )
}
impl Can {
    pub fn tx(&self, id: &str, data: &str) -> Result<String> {
        let [fd, brs, ext, rtr] = self.flags;
        let id = integer(id).context("请输入 CAN ID")?;
        ensure!(id <= limit(ext), "CAN ID 超出范围");
        ensure!(!(fd && rtr) && (!brs || fd), "FD、BRS 和 RTR 组合无效");
        let data = if rtr { String::new() } else { compact(data) };
        ensure!(
            data.len() % 2 == 0 && data.bytes().all(|b| b.is_ascii_hexdigit()),
            "请输入完整十六进制字节"
        );
        ensure!(data.len() <= if fd { 128 } else { 16 }, "数据超出帧长");
        Ok(format!(
            "SEND_CAN:ID=0x{id:X},FD={},BRS={},EXT={},RTR={},DATA={data}",
            fd as u8, brs as u8, ext as u8, rtr as u8
        ))
    }
    pub fn sent(&mut self, cmd: &str) {
        if let Some(mut f) = Fields::parse(cmd) {
            f.kind = "CAN_TX".into();
            self.update(&f, true);
            self.values.insert("DIR", "TX 请求".into());
        }
    }
    pub fn update(&mut self, f: &Fields, frame: bool) {
        if let Some(mode) = f
            .get("FILTER|CANFILTERMODE")
            .and_then(|s| MODES.iter().position(|m| m.eq_ignore_ascii_case(s)))
        {
            let ext = f.flag("FEXT|FILTER_EXT|FILTEREXT").unwrap_or_default();
            let first = f.get("FSTART|FILTER_START|FILTERSTART").unwrap_or("0");
            let last = f.get("FEND|FILTER_END|FILTEREND").unwrap_or(first);
            if let Ok(filter) = Filter::parse(mode, first, last, ext) {
                self.filter = filter;
                self.applied = true;
            }
        }
        for keys in [
            "BUS|BUS_STATUS|BUSSTATUS",
            "RX|RX_COUNT|CANRX",
            "TX|TX_COUNT|CANTX",
            "ERR|ERROR_COUNT|CANERR|LEC",
            "RXB|RXBYTES|CANRXBYTES",
            "TXB|TXBYTES|CANTXBYTES",
            "RXC|CLS_RX|RXCLASSIC|CANRXCLASSIC",
            "TXC|CLS_TX|TXCLASSIC|CANTXCLASSIC",
            "RXF|FD_RX|RXFD|CANRXFD",
            "TXF|FD_TX|TXFD|CANTXFD",
            "TXQ|TXQUEUE|CANTXQUEUE",
            "TXQD|TXQUEUEDROPS|CANTXQUEUEDROPS",
            "HWF|HWFILTER|CANHWFILTER",
            "FDROP|FILTERDROPS|CANFILTEREDDROPS",
            "FLEN|FILTERLASTLEN|CANLASTREJECTEDLEN",
        ] {
            if let Some(s) = f.get(keys) {
                self.values
                    .insert(keys.split('|').next().unwrap(), s.to_owned());
            }
        }
        if let Some(v) = f.int("FLID|FILTERLASTID|CANLASTREJECTEDID") {
            self.values.insert("FLID", format!("0x{v:X}"));
        }
        let Some(id) = f.int(if frame {
            "ID|LID"
        } else {
            "LID|LAST_ID|LASTID"
        }) else {
            return;
        };
        let bits = ["FD", "BRS", "EXT", "RTR"].map(|key| f.flag(key).unwrap_or_default());
        let flag = f
            .get("FLAGS|LFLAGS")
            .map(str::to_owned)
            .unwrap_or_else(|| flags(bits));
        let dir = f
            .get("DIR")
            .unwrap_or(if f.kind.ends_with("_TX") { "TX" } else { "RX" })
            .to_ascii_uppercase();
        let dlc = f.int("DLC|LDLC");
        let data = f.get("DATA|LDATA").unwrap_or("");
        let len = f
            .int("LEN|LLEN")
            .or(dlc)
            .unwrap_or((compact(data).len() / 2) as u32);
        if frame && dir == "RX" {
            if !self.filter.accepts(id, flag.starts_with('E')) {
                let n = self
                    .values
                    .get("FDROP")
                    .and_then(|s| integer(s))
                    .unwrap_or_default();
                self.values.insert("FDROP", n.saturating_add(1).to_string());
                self.values.insert("FLID", format!("0x{id:X}"));
                self.values.insert("FLEN", len.to_string());
                self.values.insert("MATCH", "已过滤".into());
                return;
            }
            self.values.insert("MATCH", "已接收".into());
        }
        self.values.extend([
            ("DIR", dir),
            ("LID", format!("0x{id:X}")),
            ("FLAGS", flag),
            ("LEN", len.to_string()),
            ("DLC", dlc.map_or("—".into(), |v| v.to_string())),
            ("DATA", spaced(data)),
        ]);
    }
}
