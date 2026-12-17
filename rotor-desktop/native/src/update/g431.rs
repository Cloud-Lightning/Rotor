use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 112 * 1024;
const MAGIC: u32 = 0x46574154;
const HEADER_SIZE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PortIdentity {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: Option<String>,
}

pub(crate) fn parse_version(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    body.parse::<u32>().ok()
}

pub(crate) fn capture_port_identity(port: &str) -> Option<PortIdentity> {
    serialport::available_ports()
        .ok()?
        .into_iter()
        .find(|p| p.port_name == port)
        .and_then(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(info) => Some(PortIdentity {
                vid: info.vid,
                pid: info.pid,
                serial_number: info.serial_number,
            }),
            _ => None,
        })
}

pub(crate) fn port_matches_identity(
    ports: &[serialport::SerialPortInfo],
    port: &str,
    expected: Option<&PortIdentity>,
) -> bool {
    let Some(found) = ports.iter().find(|p| p.port_name == port) else {
        return false;
    };
    let Some(exp) = expected else {
        return false;
    };
    let Some(exp_serial) = exp.serial_number.as_deref() else {
        return false;
    };
    match &found.port_type {
        serialport::SerialPortType::UsbPort(info) => {
            info.vid == exp.vid
                && info.pid == exp.pid
                && info.serial_number.as_deref() == Some(exp_serial)
        }
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Image {
    pub path: PathBuf,
    pub version: u32,
    pub crc: u32,
    pub size: usize,
    pub package: Option<PathBuf>,
}

fn intel_hex(text: &str) -> Result<Vec<u8>> {
    let mut base = 0_u32;
    let mut start = u32::MAX;
    let mut end = 0;
    let mut segments = Vec::new();
    let mut finished = false;
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let n = index + 1;
        ensure!(!finished, "HEX 第 {n} 行位于结束标记之后");
        let raw = line.strip_prefix(':').context("HEX 记录缺少冒号")?;
        ensure!(
            (10..=520).contains(&raw.len()) && raw.len() % 2 == 0 && raw.is_ascii(),
            "HEX 第 {n} 行长度无效"
        );
        let bytes = (0..raw.len())
            .step_by(2)
            .map(|offset| u8::from_str_radix(&raw[offset..offset + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .with_context(|| format!("HEX 第 {n} 行格式错误"))?;
        ensure!(
            bytes.len() == bytes[0] as usize + 5,
            "HEX 第 {n} 行字节数不符"
        );
        ensure!(
            bytes.iter().copied().fold(0u8, u8::wrapping_add) == 0,
            "HEX 第 {n} 行校验失败"
        );
        let offset = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
        let data = &bytes[4..bytes.len() - 1];
        match bytes[3] {
            0 if data.is_empty() => continue,
            0 => {
                let addr = base.checked_add(offset).context("HEX 地址溢出")?;
                start = start.min(addr);
                end = end.max(
                    addr.checked_add(data.len() as u32)
                        .context("HEX 地址溢出")?,
                );
                ensure!((end - start) as usize <= LIMIT, "HEX 地址跨度超过 112 KiB");
                segments.push((addr, data.to_vec()));
            }
            1 if data.is_empty() && offset == 0 => finished = true,
            2 | 4 if data.len() == 2 && offset == 0 => {
                let high = u16::from_be_bytes([data[0], data[1]]) as u32;
                base = high << if bytes[3] == 2 { 4 } else { 16 };
            }
            3 | 5 if data.len() == 4 && offset == 0 => (),
            _ => bail!("HEX 第 {n} 行记录类型或长度无效"),
        }
    }
    ensure!(finished && end > start, "HEX 数据为空或缺少结束记录");
    let mut output = vec![0; (end - start) as usize];
    let mut written = vec![false; output.len()];
    for (addr, data) in segments {
        let offset = (addr - start) as usize;
        for (i, byte) in data.into_iter().enumerate() {
            let pos = offset + i;
            ensure!(
                !written[pos] || output[pos] == byte,
                "HEX 地址重叠且数据冲突"
            );
            output[pos] = byte;
            written[pos] = true;
        }
    }
    Ok(output)
}

fn unpack(raw: &[u8]) -> Result<(u32, &[u8])> {
    ensure!(
        raw.len() >= HEADER_SIZE && raw.starts_with(&MAGIC.to_le_bytes()),
        "无效的 OTA 包头"
    );
    let word = |i| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
    let body = &raw[HEADER_SIZE..];
    ensure!(
        !body.is_empty() && body.len() <= LIMIT && word(8) as usize == body.len(),
        "OTA 包长度错误或超过 112 KiB"
    );
    ensure!(word(12) == crc32fast::hash(body), "OTA 包 CRC32 校验失败");
    Ok((word(4), body))
}

fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = fs::File::open(path).context("无法打开固件文件")?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= limit,
        "固件为空或超过大小限制"
    );
    Ok(bytes)
}

pub(super) fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push("_ota_pkg.bin");
    path.with_file_name(name)
}

pub(super) fn inspect(path: &Path, default_version: u32) -> Result<(Image, Vec<u8>)> {
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let mut bytes = if extension == "hex" {
        intel_hex(std::str::from_utf8(&read_limited(path, 4 * 1024 * 1024)?)?)?
    } else {
        read_limited(path, LIMIT + HEADER_SIZE)?
    };
    let mut version = default_version;
    let mut package = None;
    if extension == "ota"
        || (extension != "hex"
            && (bytes.starts_with(&MAGIC.to_le_bytes())
                || path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with("_ota_pkg.bin")))
    {
        version = unpack(&bytes)?.0;
        bytes.drain(..HEADER_SIZE);
        package = Some(path.to_owned());
    } else {
        ensure!(bytes.len() <= LIMIT, "应用固件超过 112 KiB");
        let existing = sidecar(path);
        if let Ok(raw) = read_limited(&existing, LIMIT + HEADER_SIZE) {
            if let Ok((v, payload)) = unpack(&raw) {
                if bytes.as_slice() == payload {
                    version = v;
                    package = Some(existing);
                }
            }
        }
    }
    Ok((
        Image {
            path: path.to_owned(),
            version,
            crc: crc32fast::hash(&bytes),
            size: bytes.len(),
            package,
        },
        bytes,
    ))
}

pub(super) fn prepare(expected: &Image) -> Result<(Image, Vec<u8>)> {
    let (mut image, payload) = inspect(&expected.path, expected.version)?;
    ensure!(image == *expected, "固件或同名 OTA 包已变化，请重新选择");
    if image.package.is_none() {
        let output = sidecar(&image.path);
        let mut temp = tempfile::NamedTempFile::new_in(output.parent().context("固件目录无效")?)?;
        for word in [MAGIC, image.version, image.size as u32, image.crc] {
            temp.write_all(&word.to_le_bytes())?;
        }
        temp.write_all(&[0; 16])?;
        temp.write_all(&payload)?;
        temp.as_file().sync_all()?;
        let check = read_limited(temp.path(), LIMIT + HEADER_SIZE)?;
        ensure!(
            unpack(&check)? == (image.version, payload.as_slice()),
            "写入 OTA 包后校验失败"
        );
        temp.persist(&output).context("无法保存 OTA 包")?;
        image.package = Some(output);
    }
    Ok((image, payload))
}

pub(super) fn scan(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut stack = vec![folder.to_owned()];
    let mut files = Vec::new();
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory)?.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && entry.file_name() != "CMakeFiles" {
                stack.push(path);
            } else if kind.is_file() {
                let ext = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if matches!(ext.as_str(), "hex" | "bin" | "ota")
                    && !entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("CMakeDetermineCompilerABI")
                {
                    if let Ok(meta) = entry.metadata() {
                        files.push((meta.modified().ok(), path));
                    }
                }
            }
        }
    }
    files.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

#[derive(Default)]
struct Replies {
    bytes: VecDeque<u8>,
}

impl Replies {
    fn read(&mut self, port: &mut (impl Read + ?Sized), limit: usize) -> Result<()> {
        let mut buf = [0; 512];
        match port.read(&mut buf[..limit.min(512)]) {
            Ok(0) => bail!("设备已断开"),
            Ok(n) => self.bytes.extend(&buf[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                ()
            }
            Err(err) => return Err(err.into()),
        }
        ensure!(self.bytes.len() <= 8192, "串口响应过长");
        Ok(())
    }

    fn next(&mut self) -> Result<Option<String>> {
        let Some(i) = self.bytes.iter().position(|&ch| ch == b'\n') else {
            return Ok(None);
        };
        let raw = self.bytes.drain(..=i).collect::<Vec<_>>();
        let line = String::from_utf8_lossy(&raw).trim().to_owned();
        ensure!(
            !line.starts_with("ERROR") && !line.ends_with("_FAILED"),
            "设备拒绝操作 · {line}"
        );
        Ok(Some(line))
    }

    fn wait(
        &mut self,
        port: &mut (impl Read + ?Sized),
        cancel: &AtomicBool,
        options: &[&str],
        seconds: u64,
    ) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            ensure!(!cancel.load(Ordering::Acquire), "更新已取消");
            while let Some(reply) = self.next()? {
                if options.contains(&reply.as_str()) {
                    return Ok(reply);
                }
                ensure!(
                    !matches!(
                        reply.as_str(),
                        "VERIFY_OK" | "DOWNLOAD_COMPLETE" | "INSTALLING"
                    ),
                    "设备响应顺序异常 · {reply}"
                );
            }
            ensure!(
                Instant::now() < deadline,
                "等待 {} 超时",
                options.last().unwrap()
            );
            self.read(port, 512)?;
        }
    }
}

pub(super) trait UpdatePort: Read + Write {
    fn queued(&self) -> Result<usize>;
}
impl UpdatePort for dyn serialport::SerialPort + '_ {
    fn queued(&self) -> Result<usize> {
        Ok(self.bytes_to_read()? as usize)
    }
}

pub(super) fn install<P: UpdatePort + ?Sized>(
    port: &mut P,
    data: &[u8],
    version: u32,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u8, String),
) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "更新已取消");
    ensure!(
        !data.is_empty() && data.len() <= LIMIT,
        "无效的应用固件大小"
    );
    let mut replies = Replies::default();
    progress(2, "等待设备擦除 Flash".to_owned());
    write!(port, "FW_START {} {version}\r\n", data.len())?;
    port.flush()?;
    let answer = replies.wait(port, cancel, &["OK", "ERASE_BEGIN", "ERASE_DONE"], 45)?;
    if answer != "ERASE_DONE" {
        replies.wait(port, cancel, &["ERASE_DONE"], 30)?;
    }
    let start = Instant::now();
    let mut sent = 0;
    let mut complete = false;
    for chunk in data.chunks(512) {
        ensure!(!cancel.load(Ordering::Acquire), "更新已取消");
        port.write_all(chunk)?;
        sent += chunk.len();
        let speed = sent as f64 / 1024. / start.elapsed().as_secs_f64().max(0.001);
        progress(
            5 + (sent * 85 / data.len()) as u8,
            format!("传输中 · {speed:.1} KiB/s"),
        );
        thread::sleep(Duration::from_millis(4));
        let queued = port.queued()?;
        if queued > 0 {
            replies.read(port, queued)?;
            while let Some(line) = replies.next()? {
                ensure!(
                    line != "VERIFY_OK" && line != "INSTALLING",
                    "设备校验响应提前到达"
                );
                if line == "DOWNLOAD_COMPLETE" {
                    ensure!(sent == data.len(), "设备提前结束接收，已停止更新");
                    complete = true;
                }
            }
        }
    }
    port.flush()?;
    if !complete {
        replies.wait(port, cancel, &["DOWNLOAD_COMPLETE"], 10)?;
    }
    // Do not use text queued before FW_VERIFY as the acknowledgement for it.
    while let Some(line) = replies.next()? {
        ensure!(
            line != "VERIFY_OK" && line != "INSTALLING",
            "设备校验响应提前到达"
        );
    }
    replies.bytes.clear();
    ensure!(!cancel.load(Ordering::Acquire), "更新已取消");
    progress(92, "核对设备 CRC".to_owned());
    port.write_all(b"FW_VERIFY\r\n")?;
    port.flush()?;
    replies.wait(port, cancel, &["VERIFY_OK"], 15)?;
    ensure!(!cancel.load(Ordering::Acquire), "更新已取消");
    progress(98, "正在安装，等待 USB 重新连接".to_owned());
    port.write_all(b"FW_INSTALL\r\n")?;
    let _ = port.flush(); // The MCU can reset immediately after accepting the command.
    // INSTALLING is advisory. A USB reset may interrupt the read, but never
    // discard an explicit rejection that reached the host before the reset.
    if replies.read(port, 512).is_ok() {
        while let Some(line) = replies.next()? {
            if line == "INSTALLING" {
                progress(99, "已收到安装确认，等待 USB 重新连接".to_owned());
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_hex_and_forged_records() {
        let valid = ":020000040800F2\n:020010000102EB\n:01001400AA41\n:00000001FF";
        assert_eq!(intel_hex(valid).unwrap(), [1, 2, 0, 0, 0xaa]);
        assert!(intel_hex(&valid.replace("EB", "00")).is_err());
        assert!(intel_hex(":0100000001FE\n:02000004FFFFFC\n:0100000001FE\n:00000001FF").is_err());
    }

    #[test]
    fn package_roundtrip_and_stale_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.bin");
        fs::write(&path, [1; 1280]).unwrap();
        let (info, _) = inspect(&path, 9).unwrap();
        let (pack, _) = prepare(&info).unwrap();
        let pkg = pack.package.as_ref().unwrap();
        assert_eq!(fs::metadata(pkg).unwrap().len(), 1312);
        assert_eq!(inspect(&path, 1).unwrap().0, pack);
        fs::write(&path, [2; 1280]).unwrap();
        assert!(prepare(&pack).is_err());
        assert!(inspect(&path, 1).unwrap().0.package.is_none());
        fs::write(pkg, [2; 1280]).unwrap();
        assert!(inspect(pkg, 1).is_err());
    }

    struct FakePort {
        response: io::Cursor<Vec<u8>>,
        writes: Vec<Vec<u8>>,
    }
    impl Write for FakePort {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.writes.push(data.to_vec());
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Read for FakePort {
        fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
            let pending = &self.response.get_ref()[self.response.position() as usize..];
            let length = data.len().min(11).min(
                pending
                    .iter()
                    .position(|&v| v == b'\n')
                    .map(|i| i + 1)
                    .unwrap_or(11),
            );
            self.response.read(&mut data[..length])
        }
    }
    impl UpdatePort for FakePort {
        fn queued(&self) -> Result<usize> {
            Ok(11)
        }
    }
    #[test]
    fn abort_mid_stream() {
        for cancel in [false, true] {
            let mut port = FakePort {
                response: io::Cursor::new(b"ERASE_DONE\nERROR\n".to_vec()),
                writes: vec![],
            };
            let _ = install(
                &mut port,
                &[0xaa; 1024],
                1,
                &AtomicBool::new(cancel),
                |_, _| {},
            )
            .unwrap_err();
            assert_eq!(
                port.writes.iter().filter(|w| w.len() == 512).count(),
                if cancel { 0 } else { 1 }
            );
            assert!(!port.writes.concat().windows(10).any(|w| w == b"FW_INSTALL"));
        }
    }
    #[test]
    fn no_install_on_incomplete_or_out_of_order_replies() {
        for response in [
            "ERROR\n",
            "OK\nERASE_FAILED\n",
            "ERASE_DONE\n",
            "ERASE_DONE\nVERIFY_OK\n",
            "ERASE_DONE\nDOWNLOAD_COMPLETE\n",
            "ERASE_DONE\nERROR\nVERIFY_OK\n",
        ] {
            let mut port = FakePort {
                response: io::Cursor::new(response.as_bytes().to_vec()),
                writes: vec![],
            };
            assert!(install(&mut port, &[1; 512], 1, &AtomicBool::new(false), |_, _| {}).is_err());
            assert!(!port.writes.concat().ends_with(b"FW_INSTALL\r\n"));
        }
    }
    #[test]
    fn install_only_after_verification() {
        for ack in ["VERIFY_OK", "VERIFY_FAILED"] {
            let answer = format!(
                "OK\r\nERASE_DONE\r\nPROGRESS 512\r\nPROGRESS 1024\r\nDOWNLOAD_COMPLETE\r\n{ack}\r\n"
            );
            let mut port = FakePort {
                response: io::Cursor::new(answer.into_bytes()),
                writes: Vec::new(),
            };
            let result = install(
                &mut port,
                &[3; 1280],
                17,
                &AtomicBool::new(false),
                |_, _| {},
            );
            assert_eq!(result.is_ok(), ack == "VERIFY_OK");
            let all = port.writes.concat();
            assert!(all.starts_with(b"FW_START 1280 17\r\n"));
            assert!(all.windows(11).any(|bytes| bytes == b"FW_VERIFY\r\n"));
            assert_eq!(all.ends_with(b"FW_INSTALL\r\n"), result.is_ok());
            assert_eq!(
                port.writes
                    .iter()
                    .filter(|chunk| chunk.len() >= 256)
                    .map(Vec::len)
                    .collect::<Vec<_>>(),
                [512, 512, 256]
            );
        }
    }
    #[test]
    fn parse_version_rejects_semver_and_accepts_strict_int() {
        assert_eq!(parse_version("123"), Some(123));
        assert_eq!(parse_version(" v42 "), Some(42));
        assert_eq!(parse_version("V0"), Some(0));
        assert_eq!(parse_version("1.2.3"), None);
        assert_eq!(parse_version("v1.2"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("abc"), None);
    }
    #[test]
    fn port_identity_rejects_mismatched_usb_device_or_renamed_port() {
        let ports = vec![serialport::SerialPortInfo {
            port_name: "COM9".into(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid: 0x0483,
                pid: 0x5740,
                serial_number: Some("ABC123".into()),
                manufacturer: None,
                product: None,
            }),
        }];
        let matching = PortIdentity {
            vid: 0x0483,
            pid: 0x5740,
            serial_number: Some("ABC123".into()),
        };
        let wrong_serial = PortIdentity {
            vid: 0x0483,
            pid: 0x5740,
            serial_number: Some("OTHER".into()),
        };
        let wrong_vid = PortIdentity {
            vid: 0x1A86,
            pid: 0x5740,
            serial_number: Some("ABC123".into()),
        };
        assert!(port_matches_identity(&ports, "COM9", Some(&matching)));
        assert!(!port_matches_identity(&ports, "COM10", Some(&matching)));
        assert!(!port_matches_identity(&ports, "COM9", Some(&wrong_serial)));
        assert!(!port_matches_identity(&ports, "COM9", Some(&wrong_vid)));

        let missing_serial = PortIdentity {
            vid: 0x0483,
            pid: 0x5740,
            serial_number: None,
        };
        assert!(!port_matches_identity(&ports, "COM9", None));
        assert!(!port_matches_identity(&ports, "COM9", Some(&missing_serial)));

        let renumbered = vec![serialport::SerialPortInfo {
            port_name: "COM12".into(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid: 0x0483,
                pid: 0x5740,
                serial_number: Some("ABC123".into()),
                manufacturer: None,
                product: None,
            }),
        }];
        assert!(port_matches_identity(&renumbered, "COM12", Some(&matching)));
        assert!(!port_matches_identity(&renumbered, "COM12", Some(&wrong_serial)));
    }
}
