use super::*;

fn session() -> Motor {
    let mut m = Motor::default();
    m.connected(Instant::now());
    m
}

#[test]
fn terminal_silent() {
    let mut m = Motor::default();
    assert!(m.receive("STATUS:M=4,EN=0").is_none());
    assert!(m.tick(Instant::now()).is_empty());
    assert!(!m.can_start());
}
#[test]
fn snapshot_and_stop_order() {
    assert_eq!(
        pack(&SNAPSHOT),
        b"GET_INFO\nGET_STATUS\nGET_CAN_STATUS\nGET_ZERO_STATUS\nGET_MODE\n"
    );
    assert_eq!(pack(&STOP), b"STOP_WAVE\nSTOP_MONITOR\nSTOP_FOC\n");
}
#[test]
fn staggered_polling() {
    let mut m = Motor::default();
    let now = Instant::now();
    m.connected(now);
    assert!(m.tick(now).is_empty());
    assert_eq!(m.tick(now + Duration::from_millis(200)), ["GET_STATUS"]);
    assert_eq!(
        m.tick(now + Duration::from_secs(1)),
        ["GET_STATUS", "GET_CAN_STATUS", "GET_MODE"]
    );
    assert_eq!(
        m.tick(now + Duration::from_secs(2)),
        [
            "GET_STATUS",
            "GET_CAN_STATUS",
            "GET_MODE",
            "GET_ZERO_STATUS"
        ]
    );
}
#[test]
fn packed_status() {
    let mut m = session();
    let v = m
        .receive("STATUS:P=1234,V=567,IA=100,IB=200,IC=150,VB=2400,TEMP=26.5,ENC=3456,M=2,E=0")
        .unwrap();
    assert_eq!(&v[..5], &[0.1, 0.2, 0.15, 0.567, 24.]);
    assert_eq!(&v[6..], &[1.234, 26.5, 3456.]);
    assert_eq!(m.mode, Some(2));
    assert!((v[5] - 0.26925823).abs() < 1e-6);
}
#[test]
fn raw_torque() {
    assert_eq!(session().receive("STATUS:IA=25,T=-500").unwrap()[5], -0.5);
}
#[test]
fn json_si_units() {
    let mut m = session();
    let sample=m.receive(r#"{"type":"motor_status","position":1.2,"velocity":3,"ia":-2,"torque":0.1,"vbus":24,"mode":6,"enabled":true}"#).unwrap();
    assert_eq!(sample, [-2., 0., 0., 3., 24., 0.1, 1.2, 0., 0.]);
    assert!(m.enabled);
    assert_eq!(m.mode, Some(6));
}
#[test]
fn nonfinite_status() {
    assert!(session().receive("STATUS:P=NaN").is_none());
    assert!(session().receive("STATUS:IA=1e99").is_none());
}
#[test]
fn different_mode_does_not_ack() {
    let mut m = session();
    m.receive("STATUS:M=4,EN=0,E=0");
    m.draft = Some(6);
    assert!(!m.can_start());
    m.pending = Some((6, Instant::now() + Duration::from_secs(1)));
    m.receive("STATUS:M=4,EN=0,E=0");
    assert!(m.pending.is_some() && !m.confirmed());
    m.receive("OK:MODE_SET=6");
    assert!(m.confirmed() && m.can_start());
}
#[test]
fn mode_timeout_inhibits_start() {
    let mut m = session();
    m.receive("MODE:4");
    m.pending = Some((6, Instant::now()));
    m.tick(Instant::now());
    assert_eq!(m.mode, None);
    assert!(!m.can_start());
}
#[test]
fn invalid_mode() {
    let mut m = session();
    for line in ["MODE:0", "MODE:7", "MODE:VALUE=999", "STATUS:M=-1"] {
        m.receive(line);
        assert!(!m.can_start());
    }
}
#[test]
fn fault_disables_start() {
    let mut m = session();
    m.receive("STATUS:M=4,E=1");
    assert!(!m.can_start());
    m.receive("STATUS:M=4,E=0");
    assert!(m.can_start());
}
#[test]
fn foc_feedback() {
    let mut m = session();
    m.receive("MODE:4");
    m.receive("OK:FOC_STARTED");
    assert!(m.enabled && !m.can_start());
    m.receive("OK:FOC_STOPPED");
    assert!(!m.enabled && m.can_start());
}
#[test]
fn wave_feedback() {
    let mut m = session();
    m.receive("OK:WAVE_RAW_STARTED");
    assert!(m.wave_active());
    m.receive("OK:WAVE_STOPPED");
    assert!(!m.wave_active());
    assert_eq!(m.wave_state, WaveState::Idle);
    assert_eq!(pack(&STOP[..2]), b"STOP_WAVE\nSTOP_MONITOR\n");
}
#[test]
fn wave_send_does_not_flip_before_ack() {
    let mut m = session();
    let t0 = Instant::now();
    assert!(m.request_wave(true, t0));
    assert!(!m.wave_active());
    assert!(m.wave_busy());
    assert!(matches!(m.wave_state, WaveState::Starting(_)));
}
#[test]
fn wave_confirmed_by_ack_or_first_sample() {
    let mut m = session();
    let t0 = Instant::now();
    assert!(m.request_wave(true, t0));
    m.note_wave_sample();
    assert!(m.wave_active());
    assert!(!m.wave_busy());
    assert!(m.request_wave(false, t0));
    assert!(m.wave_busy());
    m.receive("OK:MONITOR_STOPPED");
    assert_eq!(m.wave_state, WaveState::Idle);
}
#[test]
fn wave_rejected_and_timeout_and_disconnect_clear() {
    let mut m = session();
    let t0 = Instant::now();
    assert!(m.request_wave(true, t0));
    m.receive("ERROR:BUSY");
    assert!(matches!(m.wave_state, WaveState::Failed(ref s) if s == "BUSY"));
    assert!(!m.wave_busy());

    assert!(m.request_wave(true, t0));
    m.tick(t0 + Duration::from_millis(2500));
    assert!(matches!(m.wave_state, WaveState::Failed(_)));

    assert!(m.request_wave(true, t0));
    m.reset(false);
    assert_eq!(m.wave_state, WaveState::Idle);
}
#[test]
fn wave_repeated_click_ignored_while_pending() {
    let mut m = session();
    let t0 = Instant::now();
    assert!(m.request_wave(true, t0));
    assert!(!m.request_wave(true, t0 + Duration::from_millis(50)));
    assert!(!m.request_wave(false, t0 + Duration::from_millis(50)));
}
#[test]
fn wave_independent_of_foc_start_stop() {
    let mut m = session();
    let t0 = Instant::now();
    assert!(m.request_wave(true, t0));
    m.receive("OK:WAVE_STARTED");
    assert!(m.wave_active());
    m.receive("OK:FOC_STARTED");
    assert!(m.enabled && m.wave_active());
    m.receive("OK:FOC_STOPPED");
    assert!(!m.enabled && m.wave_active());
}
#[test]
fn target_by_feedback() {
    assert_eq!(ui::num(30.), "30.0");
    assert_eq!(ui::num(0.0193), "0.0193");
    for (mode, want) in [
        "",
        "",
        "Delta_Angle",
        "Id_target,Iq_target",
        "Speed_target",
        "Torque_target",
        "Position_target",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(&PARAMS[group(Some(mode), None)].join(","), want);
    }
}
#[test]
fn all_pid_groups() {
    for (i, label) in LOOPS.iter().enumerate() {
        assert_eq!(
            PARAMS[group(None, Some(i))],
            ["Kp", "Ki", "Kd"].map(|k| format!("{label}_{k}"))
        );
    }
}
#[test]
fn parse_info() {
    let mut m = session();
    m.receive("INFO:NAME=G431_FOC,VER=1.2.3,DATE=20260609,TIME=141500,HASH=abc123,FLASH=128KB,RAM=32KB,CAN_ID=3");
    assert_eq!(m.info["NAME"], "G431_FOC");
    assert_eq!(m.info["ID"], "3");
    assert_eq!(m.readable, None);
}
#[test]
fn pid_aliases() {
    let mut m = session();
    m.receive("INFO:NAME=G431_FOC,PARAM_WRITE=PositionPID|Torque-PID|Current_PID");
    assert!(m.declared[6..12].iter().all(|b| *b));
    assert!(m.declared[15..].iter().all(|b| *b));
    assert!(!m.declared[12]);
}
#[test]
fn json_capabilities() {
    let mut m = session();
    m.receive(r#"{"type":"INFO","deviceName":"G431_FOC","PARAM_WRITE":["Position_target","PID"],"PARAM_READ":true}"#);
    assert_eq!(m.readable, Some(true));
    assert!(m.declared[3] && m.declared[20]);
}
#[test]
fn unnamed_ack_fifo_and_delayed_readback() {
    let mut m = session();
    for i in 12..15 {
        m.queue(i, Some(0.12), Instant::now());
    }
    for i in 12..15 {
        m.receive("OK:PARAM_SET");
        assert!(!m.busy(i));
        assert_eq!(m.params[i].device, None);
        assert_eq!(m.params[i].state, "已应答");
    }
    let result = m.tick(Instant::now() + Duration::from_millis(151));
    assert_eq!(
        &result[..3],
        [
            "GET_PARAM:Speed_Kp",
            "GET_PARAM:Speed_Ki",
            "GET_PARAM:Speed_Kd"
        ]
    );
}
#[test]
fn unknown_param_prefers_write() {
    let mut m = session();
    m.queue(0, None, Instant::now());
    m.queue(2, Some(12.5), Instant::now());
    m.receive("ERROR:UNKNOWN_PARAM");
    assert!(m.params[2].state.contains("UNKNOWN_PARAM"));
    assert!(m.busy(0));
}
#[test]
fn read_unsupported_sticky() {
    let mut m = session();
    m.queue(0, None, Instant::now());
    m.queue(5, None, Instant::now());
    m.receive("ERROR:UNKNOWN_COMMAND");
    m.receive("INFO:NAME=G431_FOC");
    assert!(m.requests.is_empty());
    assert_eq!(m.readable, Some(false));
    assert_eq!(m.params[5].state, "不可回读");
}
#[test]
fn unrelated_error_does_not_block_probing() {
    let mut m = session();
    m.receive("ERROR:UNKNOWN_COMMAND");
    assert_eq!(m.readable, None);
}
#[test]
fn empty_response() {
    let mut m = session();
    m.receive("PARAM:Id_target=");
    assert_eq!(m.params[0].state, "空应答");
    assert_eq!(m.params[0].device, None);
}
#[test]
fn named_readback() {
    let mut m = session();
    m.receive("PARAM:Speed_Kp=0.12");
    m.receive("PARAM_VALUE:NAME=Speed_Ki,VAL=0.001");
    m.receive(r#"{"type":"param","name":"Speed_Kd","value":0.0}"#);
    assert_eq!(m.params[12].device, Some(0.12));
    assert_eq!(m.params[13].device, Some(0.001));
    assert_eq!(m.params[14].device, Some(0.));
}
#[test]
fn named_set_out_of_order() {
    let mut m = session();
    for i in 15..18 {
        m.queue(i, Some(0.), Instant::now());
    }
    m.receive("OK:PARAM_SET=Position_Ki=0.3");
    assert!(m.busy(15) && !m.busy(16) && m.busy(17));
    assert_eq!(m.params[16].device, Some(0.3));
}
#[test]
fn parameter_deadline() {
    let mut m = session();
    m.queue(20, None, Instant::now());
    assert!(m.busy(20));
    m.tick(Instant::now() + Duration::from_millis(1201));
    assert!(!m.busy(20));
    assert_eq!(m.params[20].state, "应答超时");
}
#[test]
fn invalid_number() {
    for s in ["NaN", "-inf", "1e400", "0\nSTART_FOC", ""] {
        assert!(number(s).is_none());
    }
}
#[test]
fn zeros_feedback() {
    assert_eq!(ui::save_value(1, "65535"), Some(65535));
    assert_eq!(ui::save_value(2, "65536"), None);
    assert_eq!(ui::save_value(2, "-1"), None);
    let mut m = session();
    m.receive("ZERO_STATUS:MECH=123,USER=456,USER_VALID=1");
    assert_eq!(m.info["MECH"], "123");
    assert_eq!(m.info["USER"], "456");
    m.receive("OK:USER_ZERO_SAVED=789");
    m.receive("OK:ZERO_SAVED=1024");
    assert_eq!(m.info["USER"], "789");
    assert_eq!(m.info["MECH"], "1024");
}
#[test]
fn can_ack() {
    assert_eq!(ui::save_value(0, "0"), None);
    assert_eq!(ui::save_value(0, "6"), Some(6));
    assert_eq!(ui::save_value(0, "7"), None);
    let mut m = session();
    m.pending_id = Some((5, Instant::now()));
    m.receive("OK:CAN_ID_SAVED=5");
    assert_eq!(m.info["ID"], "5");
    assert!(m.pending_id.is_none());
}
#[test]
fn can_bus_counters() {
    let mut m = session();
    m.receive("CAN_STATUS:ID=0x321,RX=12,TX=13,ERR=2,RXB=96,TXB=104,RXC=7,TXC=8,RXF=5,TXF=5,BUS=ACTIVE,LID=0x18FF50E5,LDLC=15,LEN=64,LFLAGS=EFB,LDATA=01020304AABBCCDD,HWF=1,FDROP=3,FLID=0x130,FLEN=8,TXQ=2,TXQD=1");
    assert_eq!(m.info["ID"], "801");
    let c = &m.can.values;
    for (key, value) in [
        ("RX", "12"),
        ("TX", "13"),
        ("ERR", "2"),
        ("RXB", "96"),
        ("TXB", "104"),
        ("RXC", "7"),
        ("TXC", "8"),
        ("RXF", "5"),
        ("TXF", "5"),
        ("BUS", "ACTIVE"),
        ("LID", "0x18FF50E5"),
        ("LEN", "64"),
        ("FLAGS", "EFB"),
        ("HWF", "1"),
        ("FDROP", "3"),
        ("FLID", "0x130"),
        ("TXQ", "2"),
        ("TXQD", "1"),
        ("DATA", "01 02 03 04 AA BB CC DD"),
    ] {
        assert_eq!(c[key], value);
    }
}
#[test]
fn rx_filter_preserves_last_accepted() {
    let mut m = session();
    m.receive("CAN_STATUS:ID=3,FILTER=RANGE,FSTART=0x120,FEND=0x12F,FEXT=0,FDROP=3");
    assert!(m.can.applied);
    m.receive("FDCAN_RX:ID=0x123 DLC=8 LEN=8 FD=0 BRS=0 EXT=0 RTR=0 DATA=DE AD BE EF");
    m.receive("FDCAN_RX:ID=0x130 DLC=8 LEN=8 FD=0 BRS=0 EXT=0 RTR=0 DATA=CC DD");
    assert_eq!(m.can.values["LID"], "0x123");
    assert_eq!(m.can.values["DATA"], "DE AD BE EF");
    assert_eq!(m.can.values["FLAGS"], "S--");
    assert_eq!(m.can.values["FDROP"], "4");
    assert_eq!(m.can.values["FLID"], "0x130");
    assert_eq!(m.info["ID"], "3");
}
#[test]
fn filter_command() {
    assert_eq!(
        can::Filter::parse(2, "0x120", "0x12F", false)
            .unwrap()
            .command(),
        "SET_CAN_FILTER:MODE=RANGE,START=0x120,END=0x12F,EXT=0"
    );
}
#[test]
fn filter_ranges() {
    assert!(can::Filter::parse(2, "0x120", "0x11F", false).is_err());
    assert!(can::Filter::parse(1, "0x800", "", false).is_err());
    assert!(can::Filter::parse(1, "0x1fffffff", "", true).is_ok());
    assert!(can::Filter::parse(1, "0x20000000", "", true).is_err());
}
#[test]
fn filter_retained_session_not_retained() {
    let mut m = session();
    m.receive("CAN_STATUS:FILTER=EXACT,FSTART=0x123,FEXT=0");
    m.receive("STATUS:M=3,EN=1");
    m.reset(false);
    assert_eq!(m.can.filter.first, 0x123);
    assert!(!m.can.applied && !m.enabled && !m.can_start());
}
#[test]
fn can_tx() {
    let mut m = session();
    m.can.flags = [true, true, true, false];
    let cmd = m.can.tx("0x321", "01 02 03 04").unwrap();
    assert_eq!(
        cmd,
        "SEND_CAN:ID=0x321,FD=1,BRS=1,EXT=1,RTR=0,DATA=01020304"
    );
    m.can.sent(&cmd);
    assert_eq!(m.can.values["DATA"], "01 02 03 04");
    assert_eq!(m.can.values["LID"], "0x321");
}
#[test]
fn malformed_tx() {
    let m = session();
    for (id, payload) in [
        ("0x123", "0"),
        ("0x123", "ZZ"),
        ("0x800", "00"),
        ("1\nSTART_FOC", "00"),
        ("0", "000102030405060708"),
    ] {
        assert!(m.can.tx(id, payload).is_err());
    }
}
#[test]
fn can_tx_flags() {
    let mut m = session();
    m.can.flags = [false, true, false, false];
    assert!(m.can.tx("1", "").is_err());
    m.can.flags = [true, false, false, true];
    assert!(m.can.tx("1", "").is_err());
}
#[test]
fn music_separate_session() {
    let mut m = Motor {
        music_active: true,
        ..Default::default()
    };
    m.receive("OK:MUSIC_REQUESTED");
    assert!(m.music_status.contains("播放"));
    assert!(m.receive("STATUS:M=3").is_none());
    m.receive("OK:STOP_REQUESTED");
    assert!(m.music_status.contains("停止"));
    assert!(!m.can_start());
}
#[test]
fn pending_cleared_after_disconnect() {
    let mut m = session();
    m.queue(0, Some(0.2), Instant::now());
    m.receive("OK:PARAM_SET");
    m.reset(false);
    assert!(m.tick(Instant::now() + Duration::from_secs(2)).is_empty());
    assert_eq!(m.params[0].sent, None);
}
