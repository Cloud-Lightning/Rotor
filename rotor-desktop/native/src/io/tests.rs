use super::*;
use std::net::TcpListener;
use std::time::Instant;

fn txt_line(values: &[f32]) -> Vec<u8> {
    let mut s = values.iter().map(|v| format!("{v}")).collect::<Vec<_>>().join(",");
    s.push('\n');
    s.into_bytes()
}

fn a55a(values: &[f32]) -> Vec<u8> {
    let mut data = vec![0xa5, 0x5a, values.len() as u8, 0, (values.len() * 4) as u8, 0];
    data.extend(values.iter().flat_map(|v| v.to_le_bytes()));
    data.push(data[2..].iter().fold(0u8, |s, b| s.wrapping_add(*b)));
    data
}

#[test]
fn split_frames_preserve_in_band_control_bytes() {
    let values = [f32::from_bits(0x3f80000a), f32::from_bits(0x3f80000d),
                  f32::from_bits(0x3f805aa5), -1.25];
    for (protocol, frame) in [(Protocol::A55a, a55a(&values)),
                              (Protocol::Auto, a55a(&values))] {
        for split in 0..=frame.len() {
            let mut parser = Decoder::new(protocol);
            let mut frames = vec![];
            parser.feed(&frame[..split], |_| panic!("Unexpected status"), |v| frames.push(v));
            parser.feed(&frame[split..], |_| panic!("Unexpected status"), |v| frames.push(v));
            assert_eq!(frames, [values], "{protocol:?}, split={split}");
        }
    }
}

#[test]
fn noisy_custom_stream_and_control_resync() {
    let mut corrupted = a55a(&[2., 5.]);
    *corrupted.last_mut().unwrap() ^= 1;
    let mut data = b"INFO:NAME=G431_FOC,VER=1\r\n".to_vec();
    data.extend(corrupted);
    data.extend(a55a(&[0.; 32]));
    data.extend(a55a(&[f32::NAN]));
    data.extend_from_slice(b"STATUS:M=1,IA=2500\n");
    data.extend(txt_line(&[0.125, -2.]));
    let mut parser = Decoder::new(Protocol::Auto);
    let mut lines = vec![];
    let mut frames = vec![];
    for byte in &data {
        parser.feed(&[*byte], |s| lines.push(s), |v| frames.push(v));
    }
    assert_eq!(lines, ["INFO:NAME=G431_FOC,VER=1", "STATUS:M=1,IA=2500"]);
    assert_eq!(frames, [vec![0.; 32], vec![0.125, -2.]]);
}

#[test]
fn txt_only_accepts_finite_numeric_rows() {
    let mut parser = Decoder::new(Protocol::Txt);
    let mut frames = vec![];
    let mut data = vec![b'0'; 8192];
    data.extend_from_slice(b"42\nIa:1.25,Ib:-2.5\r\n3,4\nNan,1\nMODE:4\n");
    parser.feed(&data, |s| assert_eq!(s, "MODE:4"), |v| frames.push(v));
    assert_eq!(frames, [vec![1.25, -2.5], vec![3.,4.]]);
}

fn next(link: &mut Link, mut matches: impl FnMut(&Event) -> bool) -> Event {
    let start = Instant::now();
    loop {
        if let Some(event) = link.poll() {
            if matches(&event) { return event; }
            assert!(!matches!(event, Event::Disconnected(_)), "{event:?}");
        }
        assert!(start.elapsed() < Duration::from_secs(4), "Timed out waiting for event");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn independent_can_and_uart_ports() {
    let tx=UdpSocket::bind(("127.0.0.1",0)).unwrap();
    let reserved=UdpSocket::bind(("127.0.0.1",0)).unwrap();
    let local=reserved.local_addr().unwrap().port();
    let can=UdpSocket::bind(("127.0.0.1",0)).unwrap().local_addr().unwrap().port();
    drop(reserved);
    let mut link=Link::default();
    link.connect_with_can(Endpoint::Udp{local,host:"127.0.0.1".into(),port:1341},can).unwrap();
    next(&mut link,|e|matches!(e,Event::Connected));
    tx.send_to(b"RCAN0123456789ab",("127.0.0.1",can)).unwrap();
    next(&mut link,|e|matches!(e,Event::CanDatagram(_)));
    tx.send_to(&a55a(&[2.5]),("127.0.0.1",local)).unwrap();
    next(&mut link,|e|matches!(e,Event::Samples(v,_) if v[0]==[2.5]));
    link.disconnect();
    assert!(UdpSocket::bind(("127.0.0.1",can)).is_ok());
}

#[test]
fn udp_control_is_visible_but_does_not_pollute_wave_data() {
    let source = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    source.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let local = UdpSocket::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let mut link = Link::default();
    link.connect(Endpoint::Udp { local, host:String::new(), port:0 }).unwrap();
    next(&mut link, |e| matches!(e, Event::Connected));
    source.send_to(b"udp_pong:1\n", ("127.0.0.1",local)).unwrap();
    source.send_to(&a55a(&[1., -2., 3.]), ("127.0.0.1",local)).unwrap();
    next(&mut link, |e| matches!(e, Event::Raw(data) if data == b"udp_pong:1\n"));
    next(&mut link, |e| matches!(e, Event::Samples(samples, _) if samples[0] == [1., -2., 3.]));
    link.send(b"PING\n".to_vec()).unwrap();
    let mut read = [0; 32];
    let (len, _) = source.recv_from(&mut read).unwrap();
    assert_eq!(&read[..len], b"PING\n");
    link.disconnect();
    assert!(UdpSocket::bind(("127.0.0.1", local)).is_ok());
}

#[test]
fn tcp_split_packets_and_disconnect_flush_pending_writes() {
    let listen = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut link = Link::default();
    link.connect(Endpoint::Tcp { host:"127.0.0.1".into(), port:listen.local_addr().unwrap().port() }).unwrap();
    next(&mut link, |e| matches!(e, Event::Connected));
    let (mut peer, _) = listen.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let bytes = a55a(&[-3.25, 42.]);
    peer.write_all(&bytes[..5]).unwrap();
    next(&mut link, |e| matches!(e, Event::Raw(_)));
    peer.write_all(&bytes[5..]).unwrap();
    next(&mut link, |e| matches!(e, Event::Samples(samples, _) if samples[0] == [-3.25, 42.]));
    link.send(b"STOP_WAVE\n".to_vec()).unwrap();
    link.disconnect();
    let mut bytes = vec![];
    peer.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes,b"STOP_WAVE\n");
}

#[test]
fn csv_recording_and_old_format_replay() {
    let path = std::env::temp_dir().join(format!("rotor-io-{}.csv", std::process::id()));
    let mut link = Link::default();
    link.record_named(path.clone(), &["电流".to_owned()]).unwrap();
    let batch = (0..12000).map(|i| vec![i as f32, -(i as f32)]).collect::<Vec<_>>();
    link.recorder.capture.append(&batch);
    link.record_motor(&[0.125]);
    link.stop_recording();
    next(&mut link, |e| matches!(e, Event::RecordingDone));
    assert_eq!(link.drops(), (0, 0));
    assert!(link.record(path.clone()).is_err());
    let csv = std::fs::read_to_string(&path).unwrap();
    assert!(csv.starts_with("\u{feff}frame,batch_ms,channels,CH1 电流,"));
    assert_eq!(csv.lines().count(),12002);
    link.replay(path.clone()).unwrap();
    link.pause_replay(true);
    assert!(link.poll().is_none());
    link.pause_replay(false);
    let mut frames = vec![];
    loop {
        match next(&mut link, |_| true) {
            Event::Samples(data, _) => frames.extend(data),
            Event::ReplayDone => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(&frames[..12000],&batch[..]);
    assert_eq!(frames[12000],[0.125]);
    std::fs::write(&path, "frame,batch_ms,channels,CH1\n1,10,1,1.25\n2,9,1,3\n").unwrap();
    link.replay(path.clone()).unwrap();
    assert!(matches!(link.poll(), Some(Event::Log(_))));
    next(&mut link, |e| matches!(e, Event::ReplayDone));
    std::fs::write(&path, "a,b,c\n").unwrap();
    assert!(link.replay(path.clone()).is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn control_channel_prioritized_over_sample_flood_and_overflow_explicit() {
    let listen = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listen.local_addr().unwrap().port();
    let mut link = Link::default();
    link.set_protocol(Protocol::Auto);
    link.connect(Endpoint::Tcp { host: "127.0.0.1".into(), port }).unwrap();
    let (mut peer, _) = listen.accept().unwrap();
    assert!(matches!(next(&mut link, |e| matches!(e, Event::Connected)), Event::Connected));

    // Flood data channel with >300 sample packets without polling, then send control lines
    let mut payload = Vec::new();
    for _ in 0..320 {
        payload.extend_from_slice(&a55a(&[1.0, 2.0, 3.0]));
    }
    payload.extend_from_slice(b"OK:MODE=TORQUE\nOK:PID=1.0\nOK:STOP_WAVE\n");
    peer.write_all(&payload).unwrap();
    std::thread::sleep(Duration::from_millis(80));

    let mut lines = Vec::new();
    for _ in 0..400 {
        match link.poll() {
            Some(Event::Line(l)) => lines.push(l),
            Some(_) => {}
            None => break,
        }
    }
    assert_eq!(lines, vec!["OK:MODE=TORQUE", "OK:PID=1.0", "OK:STOP_WAVE"]);
    link.disconnect();

    // Now test control channel overflow (>128 lines without polling) -> explicit Disconnected error & recoverable reconnect
    let listen2 = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port2 = listen2.local_addr().unwrap().port();
    link.connect(Endpoint::Tcp { host: "127.0.0.1".into(), port: port2 }).unwrap();
    let (mut peer2, _) = listen2.accept().unwrap();
    assert!(matches!(next(&mut link, |e| matches!(e, Event::Connected)), Event::Connected));
    let flood_lines = "STATUS:IA=0\n".repeat(160);
    peer2.write_all(flood_lines.as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    let mut got_err = false;
    for _ in 0..200 {
        if let Some(Event::Disconnected(msg)) = link.poll() {
            if msg.contains("拥塞") { got_err = true; break; }
        }
    }
    assert!(got_err, "expected explicit control congestion disconnect");
    // Session must remain recoverable
    let listen3 = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port3 = listen3.local_addr().unwrap().port();
    link.connect(Endpoint::Tcp { host: "127.0.0.1".into(), port: port3 }).unwrap();
    let _peer3 = listen3.accept().unwrap();
    assert!(matches!(next(&mut link, |e| matches!(e, Event::Connected)), Event::Connected));
    link.disconnect();
}

#[test]
fn stop_and_drain_recording_flushes_before_return() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drain.csv");
    let mut link = Link::default();
    link.record_named(path.clone(), &["Ia".into()]).unwrap();
    link.record_motor(&[1.25]);
    link.record_motor(&[2.50]);
    assert!(link.stop_and_drain_recording().is_none());
    let csv = std::fs::read_to_string(&path).unwrap();
    assert_eq!(csv.lines().count(), 3);
}

#[test]
fn tail_batch_drained_before_disconnected_event() {
    let listen = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut link = Link::default();
    link.connect(Endpoint::Tcp { host: "127.0.0.1".into(), port: listen.local_addr().unwrap().port() }).unwrap();
    next(&mut link, |e| matches!(e, Event::Connected));
    let (mut peer, _) = listen.accept().unwrap();
    peer.write_all(&a55a(&[7.5, -1.25])).unwrap();
    peer.flush().unwrap();
    drop(peer);
    std::thread::sleep(Duration::from_millis(80));
    let mut got_samples = false;
    let mut got_disconnected = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(ev) = link.poll() {
            match ev {
                Event::Samples(samples, _) if samples.iter().any(|s| s == &[7.5, -1.25]) => {
                    assert!(!got_disconnected, "tail samples arrived after Disconnected");
                    got_samples = true;
                }
                Event::Disconnected(_) => {
                    got_disconnected = true;
                    break;
                }
                _ => {}
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(got_samples, "tail samples must be delivered before Disconnected");
    assert!(got_disconnected, "expected Disconnected event");
}

#[test]
fn saturated_data_queue_drops_without_blocking_control_disconnect() {
    let listen = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut link = Link::default();
    link.connect_with_caps(
        Endpoint::Tcp { host: "127.0.0.1".into(), port: listen.local_addr().unwrap().port() },
        16,
        2,
    ).unwrap();
    next(&mut link, |e| matches!(e, Event::Connected));
    let (mut peer, _) = listen.accept().unwrap();
    let frame = a55a(&[1.0, 2.0]);
    let mut payload = Vec::with_capacity(frame.len() * 1100);
    for _ in 0..1100 {
        payload.extend_from_slice(&frame);
    }
    peer.write_all(&payload).unwrap();
    drop(peer);
    next(&mut link, |e| matches!(e, Event::Disconnected(_)));
    assert!(link.drops().0 > 0, "expected sample drops on saturated data queue");
}

#[test]
fn stop_and_drain_surfaces_writer_error() {
    let mut recorder = Recorder::default();
    recorder.writer = Some(std::thread::spawn(|| anyhow::bail!("disk full")));
    let err = recorder.stop_and_drain();
    assert!(
        err.as_deref().is_some_and(|m| m.contains("写入 CSV 失败") && m.contains("disk full")),
        "expected surfaced CSV write error, got {err:?}"
    );
}

#[test]
fn raw_recorder_preserves_00_to_ff_and_prefixes() {
    let dir = std::env::temp_dir();
    let base = format!("rotor-raw-{}", std::process::id());
    let bin_path = dir.join(format!("{base}.bin"));
    let idx_path = dir.join(format!("{base}.bin.idx"));
    let _ = std::fs::remove_file(&bin_path);
    let _ = std::fs::remove_file(&idx_path);

    let mut payload: Vec<u8> = (0u8..=255).collect();
    payload.extend_from_slice(b"PING\nCAN:123#11\nstatus_ok:1\n");

    let listen = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut link = Link::default();
    link.record_raw(bin_path.clone()).unwrap();
    link.connect(Endpoint::Tcp {
        host: "127.0.0.1".into(),
        port: listen.local_addr().unwrap().port(),
    })
    .unwrap();
    next(&mut link, |e| matches!(e, Event::Connected));
    let (mut peer, _) = listen.accept().unwrap();
    peer.write_all(&payload[..120]).unwrap();
    peer.flush().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    peer.write_all(&payload[120..]).unwrap();
    peer.flush().unwrap();
    drop(peer);
    next(&mut link, |e| matches!(e, Event::Disconnected(_)));
    assert_eq!(link.stop_and_drain_raw_recording(), None);
    assert_eq!(link.raw_drops(), 0);

    let written = std::fs::read(&bin_path).unwrap();
    assert_eq!(written, payload);
    let idx_text = std::fs::read_to_string(&idx_path).unwrap();
    assert!(idx_text.starts_with("offset,len,elapsed_us\n"));

    let _ = std::fs::remove_file(&bin_path);
    let _ = std::fs::remove_file(&idx_path);
}

#[test]
fn auto_detect_handles_a55a_and_txt_without_double_emit() {
    let mut parser = Decoder::new(Protocol::Auto);
    let mut frames = Vec::new();

    // 1) Valid A5 5A frame whose payload contains 0x0A ('\n') must not double-emit as TXT.
    let f1 = a55a(&[f32::from_bits(0x3f80000a), -2.5]);
    parser.feed(&f1, |_| {}, |v| frames.push(v));
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0], vec![f32::from_bits(0x3f80000a), -2.5]);

    // 2) Followed by a TXT row, Auto decodes it cleanly as well.
    let row = txt_line(&[3.25, 4.5]);
    parser.feed(&row, |_| {}, |v| frames.push(v));
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1], vec![3.25, 4.5]);
}
