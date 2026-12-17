//! One transport owner per session. UI events and CSV writes have separate limits.
mod decoder;
mod recording;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail, ensure};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use decoder::Decoder;
use recording::{Capture, RawCapture, RawRecorder, Recorder, Replay};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum Endpoint {
    Serial { port: String, baud: u32 },
    Udp { local: u16, host: String, port: u16 },
    Tcp { host: String, port: u16 },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Protocol {
    #[default]
    #[serde(alias = "auto", alias = "float")]
    Auto,
    #[serde(alias = "custom", alias = "a55a")]
    A55a,
    #[serde(alias = "text", alias = "txt")]
    Txt,
}

#[derive(Debug)]
pub enum Event {
    Connected,
    Pong,
    Disconnected(String),
    Raw(Vec<u8>),
    Line(String),
    Samples(Vec<Vec<f32>>, Instant),
    CanDatagram(Vec<u8>),
    Log(String),
    ReplayDone,
    RecordingDone,
}

enum Transport {
    Serial(Box<dyn serialport::SerialPort>),
    Tcp(TcpStream),
    Udp {
        socket: UdpSocket,
        target: Option<SocketAddr>,
        last: Option<SocketAddr>,
    },
}

impl Transport {
    fn open(endpoint: Endpoint) -> Result<Self> {
        let timeout = Duration::from_millis(5);
        match endpoint {
            Endpoint::Serial { port, baud } => {
                let port = serialport::new(&port, baud)
                    .data_bits(serialport::DataBits::Eight)
                    .parity(serialport::Parity::None)
                    .stop_bits(serialport::StopBits::One)
                    .flow_control(serialport::FlowControl::None)
                    .timeout(timeout)
                    .open()
                    .with_context(|| format!("无法打开 {port}"))?;
                Ok(Self::Serial(port))
            }
            Endpoint::Tcp { host, port } => {
                let addresses = (host.as_str(), port).to_socket_addrs()?;
                let mut error = None;
                for addr in addresses {
                    match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
                        Ok(stream) => {
                            stream.set_read_timeout(Some(timeout))?;
                            stream.set_write_timeout(Some(Duration::from_secs(1)))?;
                            stream.set_nodelay(true)?;
                            return Ok(Self::Tcp(stream));
                        }
                        Err(e) => error = Some(e),
                    }
                }
                if let Some(error) = error { return Err(error.into()); }
                bail!("TCP 地址无效");
            }
            Endpoint::Udp { host, local, port } => {
                let target = if !host.is_empty() && port != 0 {
                    Some((host.as_str(), port).to_socket_addrs()?
                        .find(SocketAddr::is_ipv4).context("UDP 目标地址无效")?)
                } else {
                    None
                };
                let socket = UdpSocket::bind(("0.0.0.0", local))?;
                socket.set_broadcast(true)?;
                socket.set_read_timeout(Some(timeout))?;
                socket.set_write_timeout(Some(Duration::from_secs(1)))?;
                Ok(Self::Udp { socket, target, last: None })
            }
        }
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        match self {
            Self::Serial(serial) => serial.write_all(data)?,
            Self::Tcp(stream) => stream.write_all(data)?,
            Self::Udp { socket, target, last } => {
                let peer = target.or(*last).context("请填写 UDP 目标，或先接收设备数据")?;
                ensure!(socket.send_to(data, peer)? == data.len(), "UDP 数据未完整发送");
            }
        }
        Ok(())
    }

    fn receive(&mut self, data: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Serial(port) => {
                // Read a single byte when idle, then drain queued bytes in bulk.
                let waiting = (port.bytes_to_read()? as usize).clamp(1, data.len());
                port.read(&mut data[..waiting])
            }
            Self::Tcp(stream) => {
                let n = stream.read(data)?;
                if n == 0 { return Err(ErrorKind::UnexpectedEof.into()); }
                Ok(n)
            }
            Self::Udp { socket, last, .. } => {
                let (n, peer) = socket.recv_from(data)?;
                *last = Some(peer);
                Ok(n)
            }
        }
    }
}

struct Session {
    can_reader: Option<CanReader>,
    write: Sender<Vec<u8>>,
    ctrl: Receiver<Event>,
    data: Receiver<Event>,
    stop: Arc<AtomicBool>,
    protocol: Sender<Protocol>,
    worker: JoinHandle<Result<()>>,
    opened: bool,
}

struct CanReader {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CanReader {
    fn start(port: u16, peer: Option<std::net::IpAddr>, events: Sender<Event>, drops: Arc<AtomicU64>) -> Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", port)).with_context(|| format!("CAN 端口 {port} 不可用"))?;
        socket.set_read_timeout(Some(Duration::from_millis(40)))?;
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker = thread::Builder::new().name("Rotor CAN".into()).spawn(move || {
            let mut buf = vec![0; 65536];
            while !cancelled.load(Ordering::Acquire) {
                match socket.recv_from(&mut buf) {
                    Ok((n, src)) if n >= 16 && buf.starts_with(b"RCAN") && peer.is_none_or(|ip| ip == src.ip()) => {
                        if events.try_send(Event::CanDatagram(buf[..n].to_vec())).is_err() {
                            drops.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Ok(_) => {}
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                    Err(e) => {
                        let _ = events.try_send(Event::Log(format!("CAN 接收中断 · {e}")));
                        break;
                    }
                }
            }
        })?;
        Ok(Self { stop, worker: Some(worker) })
    }
}
impl Drop for CanReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

struct Worker {
    input: Receiver<Vec<u8>>,
    changes: Receiver<Protocol>,
    ctrl: Sender<Event>,
    data: Sender<Event>,
    stop: Arc<AtomicBool>,
    drops: Arc<AtomicU64>,
    capture: Capture,
    raw_capture: RawCapture,
}

impl Worker {
    fn emit_data(&self, event: Event) {
        if self.data.try_send(event).is_err() {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn emit_ctrl(&self, event: Event) -> Result<()> {
        if self.stop.load(Ordering::Acquire) {
            let _ = self.ctrl.try_send(event);
            return Ok(());
        }
        match self.ctrl.try_send(event) {
            Ok(()) => Ok(()),
            Err(crossbeam_channel::TrySendError::Full(_)) => bail!("控制通道拥塞，会话已中断"),
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => Ok(()),
        }
    }

    fn run(self, endpoint: Endpoint, protocol: Protocol) -> Result<()> {
        let mut transport = Transport::open(endpoint)?;
        if self.stop.load(Ordering::Acquire) { return Ok(()); }
        self.emit_ctrl(Event::Connected)?;
        let mut decoder = Decoder::new(protocol);
        let mut data = vec![0; 65536];
        loop {
            let stopping = self.stop.load(Ordering::Acquire);
            for payload in self.input.try_iter().take(if stopping { usize::MAX } else { 8 }) {
                if let Err(err) = transport.send(&payload) {
                    if matches!(transport, Transport::Udp { .. }) {
                        self.emit_ctrl(Event::Log(format!("UDP 发送失败 · {err:#}")))?;
                    } else {
                        return Err(err.context("发送失败"));
                    }
                }
            }
            if stopping {
                if let Transport::Serial(serial) = &mut transport {
                    serial.flush()?;
                }
                return Ok(());
            }
            if let Some(protocol) = self.changes.try_iter().last() {
                decoder = Decoder::new(protocol);
            }
            let n = match transport.receive(&mut data) {
                Ok(0) => continue,
                Ok(n) => n,
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => continue,
                Err(e) => return Err(e).context("接收中断"),
            };
            let chunk = &data[..n];
            if let Transport::Udp{target:Some(target),last:Some(peer),..} = &transport
                && peer == target && chunk == b"udp_pong:1\n" {
                self.emit_ctrl(Event::Pong)?;
            }
            self.raw_capture.append(chunk);
            self.emit_data(Event::Raw(chunk.to_vec()));
            if matches!(transport, Transport::Udp { .. }) && chunk.len() >= 16 && chunk.starts_with(b"RCAN") {
                self.emit_data(Event::CanDatagram(chunk.to_vec()));
                continue;
            }
            if matches!(transport, Transport::Udp { .. })
                && [b"status_".as_slice(), b"udp_pong:", b"uart_status:", b"can_rx,", b"can_status:"]
                    .iter().any(|prefix| chunk.starts_with(prefix))
            {
                continue;
            }
            let mut batch = Vec::new();
            let mut ctrl_err: Option<anyhow::Error> = None;
            decoder.feed(chunk, |line| {
                if ctrl_err.is_none() {
                    if let Err(e) = self.emit_ctrl(Event::Line(line)) {
                        ctrl_err = Some(e);
                    }
                }
            }, |frame| {
                batch.push(frame);
                if batch.len() == 256 {
                    self.samples(std::mem::take(&mut batch));
                }
            });
            if let Some(e) = ctrl_err { return Err(e); }
            if !batch.is_empty() { self.samples(batch); }
        }
    }

    fn samples(&self, batch: Vec<Vec<f32>>) {
        self.capture.append(&batch);
        self.emit_data(Event::Samples(batch, Instant::now()));
    }
}

#[derive(Default)]
pub struct Link {
    session: Option<Session>,
    protocol: Protocol,
    recorder: Recorder,
    raw_recorder: RawRecorder,
    replay: Option<Replay>,
    pending: VecDeque<Event>,
    drops: Arc<AtomicU64>,
}

impl Link {
    pub fn connect(&mut self, endpoint: Endpoint) -> Result<()> {
        self.connect_internal(endpoint, 128, 256, 0)
    }

    pub fn connect_with_can(&mut self, endpoint: Endpoint, can_port: u16) -> Result<()> {
        self.connect_internal(endpoint, 128, 256, can_port)
    }

    #[cfg(test)]
    pub(crate) fn connect_with_caps(&mut self, endpoint: Endpoint, ctrl_cap: usize, data_cap: usize) -> Result<()> {
        self.connect_internal(endpoint, ctrl_cap, data_cap, 0)
    }

    fn connect_internal(&mut self, endpoint: Endpoint, ctrl_cap: usize, data_cap: usize, can_port:u16) -> Result<()> {
        ensure!(self.replay.is_none(), "请先结束回放");
        ensure!(self.session.is_none(), "请先断开当前连接");
        match &endpoint {
            Endpoint::Serial { port, baud } => ensure!(!port.trim().is_empty() && *baud > 0, "请检查串口和波特率"),
            Endpoint::Tcp { host, port } => ensure!(!host.trim().is_empty() && *port > 0, "请检查 TCP 地址和端口"),
            Endpoint::Udp { local, .. } => ensure!(*local > 0, "请检查 UDP 监听端口"),
        }
        let (write, input) = bounded(64);
        let (ctrl_tx, ctrl) = bounded(ctrl_cap);
        let (data_tx, data) = bounded(data_cap);
        let (protocol, changes) = bounded(16);
        let stop = Arc::new(AtomicBool::new(false));
        self.drops = Arc::default();
        let can_reader = match &endpoint {
            Endpoint::Udp {local,host,..} if can_port != 0 && can_port != *local =>
                Some(CanReader::start(can_port,host.parse().ok(),data_tx.clone(),self.drops.clone())?),
            _ => None,
        };
        let worker = Worker {
            input,
            changes,
            ctrl: ctrl_tx,
            data: data_tx,
            stop: stop.clone(),
            drops: self.drops.clone(),
            capture: self.recorder.capture.clone(),
            raw_capture: self.raw_recorder.capture.clone(),
        };
        let current = self.protocol;
        let worker = thread::Builder::new().name("Rotor link".into())
            .spawn(move || worker.run(endpoint, current))?;
        self.session = Some(Session { can_reader, write, ctrl, data, stop, protocol, worker, opened: false });
        Ok(())
    }

    pub fn disconnect(&mut self) {
        if let Some(session) = self.session.take() {
            session.stop.store(true, Ordering::Release);
            // Pending DNS/TCP connections have no active handle to release.
            if session.opened || session.worker.is_finished() {
                if let Ok(Err(error)) = session.worker.join() {
                    self.pending.push_back(Event::Log(format!("断开连接 · {error:#}")));
                }
            }
        }
    }

    pub fn send(&self, data: Vec<u8>) -> Result<()> {
        let session = self.session.as_ref().context("设备尚未连接")?;
        ensure!(session.opened, "正在连接");
        ensure!(!data.is_empty(), "发送内容为空");
        session.write.try_send(data).map_err(|e| match e {
            crossbeam_channel::TrySendError::Full(_) => anyhow::anyhow!("发送队列已满"),
            crossbeam_channel::TrySendError::Disconnected(_) => anyhow::anyhow!("设备已断开"),
        })
    }

    pub fn poll(&mut self) -> Option<Event> {
        if let Some(event) = self.pending.pop_front() { return Some(event); }
        if let Some(result) = self.recorder.finished() {
            self.pending.push_back(Event::RecordingDone);
            return Some(Event::Log(result));
        }
        if let Some(result) = self.raw_recorder.finished() {
            return Some(Event::Log(result));
        }
        if let Some(replay) = &mut self.replay {
            match replay.poll() {
                Ok(Some(Event::ReplayDone)) => {
                    self.replay = None;
                    return Some(Event::ReplayDone);
                }
                Ok(event) => return event,
                Err(err) => {
                    self.replay = None;
                    self.pending.push_back(Event::ReplayDone);
                    return Some(Event::Log(format!("回放中断 · {err:#}")));
                }
            }
        }
        let session = self.session.as_mut()?;
        match session.ctrl.try_recv() {
            Ok(event) => {
                if matches!(event, Event::Connected) { session.opened = true; }
                return Some(event);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                let session = self.session.take()?;
                return self.finish_disconnected_session(session);
            }
        }
        match session.data.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                let session = self.session.take()?;
                self.finish_disconnected_session(session)
            }
        }
    }

    fn finish_disconnected_session(&mut self, session: Session) -> Option<Event> {
        drop(session.can_reader);
        while let Ok(buffered) = session.ctrl.try_recv() {
            self.pending.push_back(buffered);
        }
        while let Ok(buffered) = session.data.try_recv() {
            self.pending.push_back(buffered);
        }
        let message = match session.worker.join() {
            Ok(Ok(())) => "设备已断开".into(),
            Ok(Err(err)) => format!("{err:#}"),
            Err(_) => "通信线程异常退出".into(),
        };
        self.pending.push_back(Event::Disconnected(message));
        self.pending.pop_front()
    }

    pub fn set_protocol(&mut self, protocol: Protocol) {
        self.protocol = protocol;
        if let Some(session) = &self.session {
            let _ = session.protocol.try_send(protocol);
        }
    }

    pub fn record(&mut self, path: PathBuf) -> Result<()> {
        self.record_named(path, &[])
    }

    pub fn record_named(&mut self, path: PathBuf, names: &[String]) -> Result<()> {
        self.record_source(path,names,false)
    }

    pub fn record_source(&mut self,path:PathBuf,names:&[String],can:bool)->Result<()> {
        ensure!(self.replay.is_none(), "请先结束回放");
        self.recorder.start(path, names, can)
    }

    pub fn record_can_sample(&self, values:&[f32]) {
        self.recorder.capture.append_can(values);
    }

    pub fn record_motor(&mut self, values: &[f32]) {
        if (1..=32).contains(&values.len()) && values.iter().all(|v| v.is_finite()) {
            self.recorder.capture.append(&[values.to_vec()]);
        }
    }

    pub fn stop_recording(&mut self) { self.recorder.stop(); }

    pub fn stop_and_drain_recording(&mut self) -> Option<String> { self.recorder.stop_and_drain() }

    pub fn record_raw(&mut self, path: PathBuf) -> Result<()> {
        ensure!(self.replay.is_none(), "请先结束回放");
        self.raw_recorder.start(path)
    }

    pub fn stop_raw_recording(&mut self) {
        self.raw_recorder.stop();
    }

    pub fn stop_and_drain_raw_recording(&mut self) -> Option<String> {
        self.raw_recorder.stop_and_drain()
    }

    pub fn raw_drops(&self) -> u64 {
        self.raw_recorder.drops()
    }

    pub fn replay(&mut self, path: PathBuf) -> Result<()> {
        ensure!(self.session.is_none(), "回放前请断开连接");
        ensure!(!self.recorder.active() && self.replay.is_none(), "请先结束录制或回放");
        self.replay = Some(Replay::open(path)?);
        self.drops.store(0, Ordering::Relaxed);
        Ok(())
    }

    pub fn pause_replay(&mut self, paused: bool) {
        if let Some(replay) = &mut self.replay { replay.pause(paused); }
    }

    pub fn stop_replay(&mut self) { self.replay = None; }

    pub fn drops(&self) -> (u64, u64) {
        (self.drops.load(Ordering::Relaxed), self.recorder.drops())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.disconnect();
        self.stop_recording();
        self.stop_raw_recording();
    }
}

#[cfg(test)]
mod poll_tests {
    use super::*;

    #[test]
    fn poll_drains_full_bounded_ctrl_and_data_queues_once_on_disconnect() {
        let (ctrl_tx, ctrl_rx) = bounded::<Event>(4);
        let (data_tx, data_rx) = bounded::<Event>(4);
        let (_write_tx, _write_rx) = bounded::<Vec<u8>>(4);
        let (_proto_tx, _proto_rx) = bounded::<Protocol>(4);
        let (w_tx, _w_rx) = bounded::<Vec<u8>>(1);
        let (p_tx, _p_rx) = bounded::<Protocol>(1);

        for i in 0..4 {
            ctrl_tx.try_send(Event::Line(format!("OK:CTRL_{i}"))).unwrap();
            data_tx.try_send(Event::Samples(vec![vec![i as f32]], Instant::now())).unwrap();
        }
        assert!(ctrl_tx.try_send(Event::Line("OVERFLOW".into())).is_err());
        assert!(data_tx.try_send(Event::Samples(vec![vec![99.0]], Instant::now())).is_err());

        drop(ctrl_tx);
        drop(data_tx);

        let worker = thread::spawn(|| Ok(()));
        let mut link = Link::default();
        link.session = Some(Session {
            can_reader: None,
            write: w_tx,
            protocol: p_tx,
            ctrl: ctrl_rx,
            data: data_rx,
            stop: Arc::new(AtomicBool::new(false)),
            worker,
            opened: true,
        });

        let mut events = Vec::new();
        while let Some(ev) = link.poll() {
            events.push(ev);
        }

        let ctrl_lines: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                Event::Line(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        let data_vals: Vec<f32> = events
            .iter()
            .filter_map(|e| match e {
                Event::Samples(b, _) => Some(b[0][0]),
                _ => None,
            })
            .collect();
        let disconnects = events
            .iter()
            .filter(|e| matches!(e, Event::Disconnected(_)))
            .count();

        assert_eq!(ctrl_lines, vec!["OK:CTRL_0", "OK:CTRL_1", "OK:CTRL_2", "OK:CTRL_3"]);
        assert_eq!(data_vals, vec![0.0, 1.0, 2.0, 3.0]);
        assert_eq!(disconnects, 1);
        assert!(matches!(events.last(), Some(Event::Disconnected(_))));
    }

    #[test]
    fn tcp_roundtrip_a55a_and_tx_echo() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut rx = [0u8; 9];
            stream.read_exact(&mut rx).unwrap();
            assert_eq!(&rx, b"PING_TCP\n");

            let mut payload = Vec::with_capacity(200 * 23);
            for i in 0..200u32 {
                let f0 = i as f32;
                let f1 = (i as f32) * 0.5;
                let f2 = -(i as f32);
                let f3 = 1.25f32;
                let mut frame = vec![0xA5, 0x5A, 4, 0, 16, 0];
                for v in [f0, f1, f2, f3] {
                    frame.extend_from_slice(&v.to_le_bytes());
                }
                let sum = frame[2..].iter().fold(0u8, |s, b| s.wrapping_add(*b));
                frame.push(sum);
                payload.extend_from_slice(&frame);
            }
            stream.write_all(&payload).unwrap();
            stream.flush().unwrap();
            thread::sleep(Duration::from_millis(200));
        });

        let mut link = Link::default();
        link.set_protocol(Protocol::A55a);
        link.connect(Endpoint::Tcp {
            host: "127.0.0.1".into(),
            port,
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut connected = false;
        let mut samples: Vec<Vec<f32>> = Vec::new();
        while Instant::now() < deadline && samples.len() < 200 {
            while let Some(ev) = link.poll() {
                match ev {
                    Event::Connected => {
                        connected = true;
                        link.send(b"PING_TCP\n".to_vec()).unwrap();
                    }
                    Event::Samples(batch, _) => samples.extend(batch),
                    _ => {}
                }
            }
            if samples.len() < 200 {
                thread::sleep(Duration::from_millis(5));
            }
        }

        assert!(connected, "TCP client did not receive Event::Connected");
        assert_eq!(samples.len(), 200);
        assert_eq!(samples[0], vec![0.0, 0.0, 0.0, 1.25]);
        assert_eq!(samples[199], vec![199.0, 99.5, -199.0, 1.25]);
        assert_eq!(link.drops(), (0, 0));

        link.disconnect();
        server.join().unwrap();
    }
}
