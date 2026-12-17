//! Wireless_Serial_Esp32c5 HTTP protocols. Never follow a redirect or replay a POST.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use url::Url;

const PROJECT: &str = "Wireless_Serial_Esp32c5";
const SLOT: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Image {
    pub path: PathBuf,
    pub version: String,
    pub size: usize,
    pub elf: String,
    pub digest: String,
    pub appended: bool,
}

pub(crate) fn inspect(path: &Path) -> Result<(Image, Vec<u8>)> {
    let mut b = Vec::new();
    File::open(path)?
        .take((SLOT + 1) as u64)
        .read_to_end(&mut b)?;
    ensure!(
        (288..=SLOT).contains(&b.len()),
        "请选择 4 MiB 以内的 C5 应用固件"
    );
    let name = |s: std::ops::Range<usize>| b[s].split(|v| *v == 0).next().unwrap_or(&[]);
    ensure!(
        b[0] == 0xe9
            && b[12..14] == [0x17, 0]
            && b[32..36] == [0x32, 0x54, 0xcd, 0xab]
            && name(80..112) == PROJECT.as_bytes(),
        "需要 Wireless_Serial_Esp32c5 的应用 BIN 文件"
    );
    let version = std::str::from_utf8(name(48..80))?.to_string();
    ensure!(!version.is_empty() && b[23] <= 1, "应用固件头无效");
    let appended = b[23] == 1;
    let end = b.len() - 32 * b[23] as usize;
    let hash = Sha256::digest(&b[..end]);
    ensure!(
        !appended || (end >= 288 && hash[..] == b[end..]),
        "固件 SHA-256 校验失败"
    );
    let elf = b[176..208]
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect::<String>();
    Ok((
        Image {
            path: path.to_owned(),
            version,
            size: b.len(),
            elf,
            digest: format!("{hash:x}"),
            appended,
        },
        b,
    ))
}

pub(super) fn address(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let url = Url::parse(&full).context("请输入设备 IP 或 HTTP(S) 地址")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !full.contains(['@', '\\'])
            && !full.chars().any(char::is_whitespace)
            && matches!(url.path(), "/" | "/config" | "/ota"),
        "请输入设备 IP 或 HTTP(S) 地址"
    );
    Ok(url.origin().ascii_serialization())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Device {
    pub origin: String,
    pub version: String,
    pub elf: Option<String>,
    pub run: String,
    pub next: String,
    pub capacity: usize,
    pub busy: bool,
}

impl Device {
    pub fn ready(&self, image: Option<&Image>) -> Result<()> {
        ensure!(!self.busy, "设备正在升级或等待重启");
        ensure!(
            image.is_none_or(|i| i.size <= self.capacity),
            "固件超出目标分区容量"
        );
        Ok(())
    }
    fn verified(&self, image: &Image) -> Result<()> {
        ensure!(
            self.version == image.version
                && self
                    .elf
                    .as_ref()
                    .is_none_or(|e| e.eq_ignore_ascii_case(&image.elf)),
            "已切换分区，运行固件与所选文件不一致"
        );
        Ok(())
    }
}

fn parse(origin: &str, s: &Value, legacy: Option<&Value>) -> Result<Device> {
    let (run, next, version) = if let Some(cfg) = legacy {
        ensure!(cfg["device"]["project"] == PROJECT, "旧版设备项目名不匹配");
        (&s["run"], &s["next"], &cfg["device"]["fw"])
    } else {
        ensure!(s["started"] == true, "设备未启动 OTA 服务");
        (&s["runningPartition"], &s["updatePartition"], &s["version"])
    };
    ensure!(
        s.get("project").is_none_or(|v| v == PROJECT)
            && s.get("chipId").is_none_or(|v| v == 23)
            && matches!(
                (run.as_str(), next.as_str()),
                (Some("ota_0"), Some("ota_1")) | (Some("ota_1"), Some("ota_0"))
            )
            && version.as_str().is_some_and(|v| !v.is_empty())
            && s["running"].is_boolean()
            && s["ready"].is_boolean(),
        "请检查设备型号、版本和 OTA 分区"
    );
    let capacity = match s.get("capacity") {
        None => SLOT,
        Some(v) => usize::try_from(v.as_u64().context("分区容量无效")?)?,
    };
    let elf = s
        .get("elfSha256")
        .map(|v| v.as_str().map(str::to_owned).context("ELF 格式无效"))
        .transpose()?;
    Ok(Device {
        origin: origin.to_owned(),
        version: version.as_str().unwrap_or_default().into(),
        elf,
        run: run.as_str().unwrap_or_default().into(),
        next: next.as_str().unwrap_or_default().into(),
        capacity,
        busy: s["running"] == true || s["ready"] == true,
    })
}

fn client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(Duration::from_millis(3500))
        .build()
}
fn bytes(r: ureq::Response) -> Result<Vec<u8>> {
    ensure!(r.status() == 200, "设备返回 HTTP {}", r.status());
    let mut b = Vec::new();
    r.into_reader().take(16384).read_to_end(&mut b)?;
    ensure!(b.len() < 16384, "设备回复过长");
    Ok(b)
}
fn get(origin: &str, path: &str) -> Result<Value> {
    let r = client()
        .get(&format!("{origin}{path}"))
        .call()
        .context("无法读取设备，请检查地址与网络")?;
    serde_json::from_slice(&bytes(r)?).context("设备未返回有效的状态")
}
pub(crate) fn status(origin: &str) -> Result<Device> {
    let s = get(origin, "/api/ota/status")?;
    let legacy =
        if s.get("run").is_some() && s.get("next").is_some() && s.get("runningPartition").is_none()
        {
            Some(get(origin, "/api/config")?)
        } else {
            None
        };
    parse(origin, &s, legacy.as_ref())
}

struct Upload<'a> {
    data: &'a [u8],
    total: usize,
    last: u8,
    progress: &'a mut dyn FnMut(u8, String),
}
impl Read for Upload<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read(b)?;
        let percent = 5 + (85 * (self.total - self.data.len()) / self.total) as u8;
        if percent != self.last {
            self.last = percent;
            (self.progress)(
                percent,
                format!(
                    "上传中 · {} / {} KiB",
                    (self.total - self.data.len()) / 1024,
                    self.total / 1024
                ),
            );
        }
        Ok(n)
    }
}

fn check_upload(response: &[u8]) -> Result<()> {
    ensure!(
        matches!(response.trim_ascii(), b"OK" | b"OTA OK. Rebooting..."),
        "更新回复异常，请重新读取设备状态"
    );
    Ok(())
}

pub(super) fn install(
    device: &Device,
    image: &Image,
    mut progress: impl FnMut(u8, String),
) -> Result<Device> {
    let now = status(&device.origin)?;
    now.ready(Some(image))?;
    ensure!(&now == device, "设备状态已变化，请重新读取");
    let (check, data) = inspect(&image.path)?;
    ensure!(&check == image, "固件已变化，请重新选择");
    let r = client()
        .post(&format!("{}/ota", device.origin))
        .timeout(Duration::from_secs(20))
        .set("Content-Type", "application/octet-stream")
        .set("Content-Length", &data.len().to_string())
        .send(Upload {
            data: &data,
            total: data.len(),
            last: 0,
            progress: &mut progress,
        });
    let response = match r {
        Err(ureq::Error::Status(400, r)) => {
            let mut err = Vec::new();
            r.into_reader().take(120).read_to_end(&mut err)?;
            bail!("设备拒绝更新 · {}", String::from_utf8_lossy(&err))
        }
        r => bytes(r.context("未收到更新确认，请重新读取设备状态")?)?,
    };
    check_upload(&response)?;
    progress(95, "已收到写入确认，等待重启并核对运行分区".into());
    let deadline = Instant::now() + Duration::from_secs(35);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1500));
        if let Ok(after) = status(&device.origin) {
            if after.run == device.next {
                after.verified(image)?;
                return Ok(after);
            }
        }
    }
    bail!("已收到写入确认，重启后未核实目标分区，请检查设备地址")
}

pub(super) const FIELDS: &[(&str, &str, &str)] = &[
    ("baud", "UART 波特率", "/baud"),
    ("mode", "输出 · RAW / A55A / AUTO", "/mode"),
    (
        "uartChannel",
        "UART · 0 通道1 / 1 通道0 / 2 双通道",
        "/uartChannel",
    ),
    ("udpIp", "UDP 目标 IP", "/udpRemoteIp"),
    ("udpLocal", "设备监听端口", "/udpLocal"),
    ("udpRemote", "电脑监听端口", "/udpRemote"),
    (
        "wifiMode",
        "Wi-Fi · 0 AP / 1 STA / 2 双模 / 3 关",
        "/wifiMode",
    ),
    ("band", "频段 · 2.4G / 5G", "/band"),
    ("apIp", "热点 IP", "/apIp"),
    ("apSsid", "本机热点名称", "/wifi/apSsid"),
    ("ssid", "STA 网络名称", "/wifi/ssid"),
    ("pass", "STA 密码 · 留空保持", ""),
    ("canFd", "CAN FD · 0 关 / 1 开", "/can/fd"),
    ("canBrs", "BRS · 0 关 / 1 开", "/can/brs"),
    ("canNom", "CAN 仲裁波特率", "/can/nominal"),
    ("canData", "CAN 数据波特率", "/can/data"),
    ("canFilter", "硬件滤波 · 0 全收 / 1 范围滤波", "/can/filterEnabled"),
    ("canFilterExt", "滤波帧类型 · 0 标准帧 / 1 扩展帧", "/can/filterExt"),
    ("canFilterStart", "滤波起始 ID (HEX)", "/can/filterStart"),
    ("canFilterEnd", "滤波结束 ID (HEX)", "/can/filterEnd"),
];

fn parse_hex_id(raw: &str) -> Option<u32> {
    let s = raw.trim();
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if hex.is_empty() || hex.len() > 8 {
        return None;
    }
    u32::from_str_radix(hex, 16)
        .ok()
        .filter(|&v| v <= 0x1FFF_FFFF)
}
pub(super) type Form = BTreeMap<&'static str, String>;

fn fields(cfg: &Value) -> Form {
    FIELDS
        .iter()
        .filter_map(|&(key, _, path)| {
            let v = if key == "pass" {
                String::new()
            } else {
                match cfg.pointer(path)? {
                    Value::Bool(b) => u8::from(*b).to_string(),
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                }
            };
            Some((key, v))
        })
        .collect()
}
pub(crate) fn config(origin: &str) -> Result<Form> {
    let cfg = get(origin, "/api/config")?;
    ensure!(cfg["device"]["project"] == PROJECT, "通信配置项目名不匹配");
    let form = fields(&cfg);
    ensure!(
        form.contains_key("baud") && form.contains_key("mode"),
        "缺少设备串口配置"
    );
    Ok(form)
}

pub(super) fn validate(form: &Form) -> Result<()> {
    for &(key, title, _) in FIELDS {
        let Some(v) = form.get(key) else { continue };
        let valid = match key {
            "baud" => v
                .parse::<u32>()
                .is_ok_and(|n| (1200..=3_000_000).contains(&n)),
            "canNom" | "canData" => v.parse::<u32>().is_ok_and(|n| n > 0),
            "mode" => matches!(v.as_str(), "RAW" | "A55A" | "AUTO"),
            "uartChannel" => matches!(v.as_str(), "0" | "1" | "2"),
            "wifiMode" => matches!(v.as_str(), "0" | "1" | "2" | "3"),
            "band" => matches!(v.as_str(), "2.4G" | "5G"),
            "udpRemote" | "udpLocal" => v.parse::<u16>().is_ok_and(|n| n > 0),
            "apIp" | "udpIp" => v.parse::<std::net::Ipv4Addr>().is_ok(),
            "apSsid" | "ssid" => v.len() <= 32,
            "pass" => v.len() <= 64,
            "canFd" | "canBrs" | "canFilter" | "canFilterExt" => matches!(v.as_str(), "0" | "1"),
            "canFilterStart" | "canFilterEnd" => parse_hex_id(v).is_some(),
            _ => false,
        };
        ensure!(valid && !v.contains('\0'), "{title} 输入无效");
    }
    if let (Some(s_raw), Some(e_raw)) = (form.get("canFilterStart"), form.get("canFilterEnd")) {
        let ext = form.get("canFilterExt").is_some_and(|v| v == "1");
        let max_id = if ext { 0x1FFF_FFFF } else { 0x7FF };
        let start = parse_hex_id(s_raw).unwrap_or(0);
        let end = parse_hex_id(e_raw).unwrap_or(0);
        ensure!(
            start <= max_id && end <= max_id && start <= end,
            "CAN 硬件滤波 ID 范围无效（标准帧 0x0~0x7FF，扩展帧 0x0~0x1FFFFFFF，且起始 <= 结束）"
        );
    }
    Ok(())
}

fn encode_form(prior: &Form, form: &Form) -> String {
    let diff = form
        .iter()
        .filter(|(k, v)| matches!(**k, "baud" | "mode") || prior.get(*k) != Some(*v));
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(diff)
        .finish()
}
pub(crate) fn apply(origin: &str, prior: &Form, form: &Form) -> Result<String> {
    validate(form)?;
    ensure!(&config(origin)? == prior, "设备通信配置已变化，请重新读取");
    let body = encode_form(prior, form);
    let r = client()
        .post(&format!("{origin}/api/config"))
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_bytes(body.as_bytes())
        .map_err(|_| anyhow::anyhow!("未收到配置确认，请重新读取设备配置"))?;
    let ack: Value = serde_json::from_slice(&bytes(r)?)?;
    ensure!(ack["ok"] == true, "设备未确认应用全部配置，请重新读取");
    let readback = fields(&ack["applied"]);
    ensure!(
        form.iter()
            .all(|(k, v)| *k == "pass" || readback.get(k) == Some(v)),
        "设备实际应用值与提交内容不同，请重新读取"
    );
    Ok(if ack["networkReconnect"] == true {
        "设备确认已应用，网络正在重连，请核对设备 IP"
    } else {
        "设备确认已应用通信配置"
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn upload_is_raw_and_only_success_replies_advance() {
        let bytes: Vec<_> = (0..=255).cycle().take(3029).collect();
        let mut progress = Vec::new();
        let mut received = Vec::new();
        Upload {
            data: &bytes,
            total: bytes.len(),
            last: 0,
            progress: &mut |p, _| progress.push(p),
        }
        .read_to_end(&mut received)
        .unwrap();
        assert_eq!(received, bytes);
        assert_eq!(progress.last(), Some(&90));
        check_upload(b"OK\r\n").unwrap();
        check_upload(b"OTA OK. Rebooting...").unwrap();
        for invalid in ["ERROR", "OK but failed", "", "OTA OK"] {
            assert!(check_upload(invalid.as_bytes()).is_err());
        }
    }
    #[test]
    fn config_post_has_mandatory_values_and_only_changed_fields() {
        let a = fields(&json!({"baud":115200,"mode":"RAW","wifi":{"ssid":"ABC"},"udpLocal":1341}));
        let mut b = a.clone();
        b.insert("ssid", "A & +".to_string());
        assert_eq!(encode_form(&a, &b), "baud=115200&mode=RAW&ssid=A+%26+%2B");
    }
    #[test]
    fn old_and_new_devices() {
        let legacy = json!({"run":"ota_0","next":"ota_1","running":false,"ready":false});
        let cfg = json!({"device":{"project":PROJECT,"fw":"1.0"},"baud":115200,"mode":"AUTO","udpRemoteIp":"192.168.4.2","can":{"fd":true}});
        let a = parse("host", &legacy, Some(&cfg)).unwrap();
        let mut s = json!({"started":true,"running":false,"ready":false,"version":"1.0","runningPartition":"ota_0","updatePartition":"ota_1","capacity":SLOT,"chipId":23});
        assert_eq!(parse("host", &s, None).unwrap(), a);
        assert!(
            parse(
                "host",
                &legacy,
                Some(&json!({"device":{"project":"wrong","fw":"1.0"}}))
            )
            .is_err()
        );
        for (key, value) in [
            ("started", json!(1)),
            ("capacity", json!(false)),
            ("running", json!(0)),
            ("chipId", json!(2)),
            ("runningPartition", json!("ota_1")),
            ("elfSha256", Value::Null),
        ] {
            let mut bad = s.clone();
            bad[key] = value;
            assert!(parse("host", &bad, None).is_err());
        }
        s["ready"] = json!(true);
        assert!(parse("host", &s, None).unwrap().ready(None).is_err());
        let mut form = fields(&cfg);
        assert_eq!(form["udpIp"], "192.168.4.2");
        assert_eq!(form["canFd"], "1");
        validate(&form).unwrap();
        form.insert("udpLocal", "65536".into());
        assert!(validate(&form).is_err());
    }
    #[test]
    fn origins() {
        assert_eq!(address("192.168.4.1/config").unwrap(), "http://192.168.4.1");
        assert_eq!(
            address("https://localhost:1234/ota").unwrap(),
            "https://localhost:1234"
        );
        for bad in [
            "",
            "http://host/path",
            "user:pass@host",
            "http://host?q=x",
            "ftp://host",
            "host#f",
        ] {
            assert!(address(bad).is_err());
        }
    }
    #[test]
    fn integrity_and_boot_identity() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.bin");
        let mut data = vec![0; 288];
        data[0] = 0xe9;
        data[12] = 23;
        data[23] = 1;
        data[32..36].copy_from_slice(&[0x32, 0x54, 0xcd, 0xab]);
        data[80..80 + PROJECT.len()].copy_from_slice(PROJECT.as_bytes());
        data[48] = b'1';
        data.extend_from_slice(&Sha256::digest(&data));
        std::fs::write(&path, &data).unwrap();
        let image = inspect(&path).unwrap().0;
        assert!(image.appended);
        let mut d = Device {
            origin: "host".into(),
            version: "1".into(),
            elf: None,
            capacity: 320,
            run: "ota_0".into(),
            next: "ota_1".into(),
            busy: false,
        };
        d.ready(Some(&image)).unwrap();
        d.verified(&image).unwrap();
        d.capacity = 319;
        d.elf = Some("wrong".into());
        assert!(d.ready(Some(&image)).is_err());
        assert!(d.verified(&image).is_err());
        data[212] = 1;
        std::fs::write(&path, &data).unwrap();
        assert!(inspect(&path).is_err());
    }
    #[test]
    #[ignore = "optional local build artifact"]
    fn local_image() {
        let path = std::env::var_os("ROTOR_C5_TEST_IMAGE").unwrap();
        let image = inspect(Path::new(&path)).unwrap().0;
        println!(
            "{} {} bytes · sha256 {}",
            image.version, image.size, image.digest
        );
    }
}
