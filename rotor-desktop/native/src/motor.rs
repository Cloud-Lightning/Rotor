//! G431 CDC sessions. Only feedback changes the confirmed mode or FOC state.
mod can;
mod protocol;
#[cfg(test)]
mod tests;
mod ui;

use crate::Rotor;
use can::Can;
use gpui_kit::Context;
use protocol::Fields;
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

const MODES: [&str; 7] = [
    "空闲",
    "校准",
    "开环",
    "电流环",
    "速度环",
    "转矩环",
    "位置环",
];
const LOOPS: [&str; 5] = ["Id", "Iq", "Speed", "Position", "Torque"];
const PARAMS: [&str; 21] = [
    "Id_target",
    "Iq_target",
    "Speed_target",
    "Position_target",
    "Torque_target",
    "Delta_Angle",
    "Id_Kp",
    "Id_Ki",
    "Id_Kd",
    "Iq_Kp",
    "Iq_Ki",
    "Iq_Kd",
    "Speed_Kp",
    "Speed_Ki",
    "Speed_Kd",
    "Position_Kp",
    "Position_Ki",
    "Position_Kd",
    "Torque_Kp",
    "Torque_Ki",
    "Torque_Kd",
];
const SNAPSHOT: [&str; 5] = [
    "GET_INFO",
    "GET_STATUS",
    "GET_CAN_STATUS",
    "GET_ZERO_STATUS",
    "GET_MODE",
];
const STOP: [&str; 3] = ["STOP_WAVE", "STOP_MONITOR", "STOP_FOC"];

fn group(mode: Option<usize>, pid: Option<usize>) -> std::ops::Range<usize> {
    if let Some(i) = pid {
        return 6 + i * 3..9 + i * 3;
    }
    match mode {
        Some(2) => 5..6,
        Some(3) => 0..2,
        Some(4) => 2..3,
        Some(5) => 4..5,
        Some(6) => 3..4,
        _ => 0..0,
    }
}
fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|x| x.is_finite())
}

#[derive(Default)]
struct Parameter {
    device: Option<f64>,
    sent: Option<f64>,
    state: String,
    verify: Option<Instant>,
}
struct Request {
    index: usize,
    write: bool,
    end: Instant,
}

#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub(crate) enum WaveState {
    #[default]
    Idle,
    Starting(Instant),
    Active,
    Stopping(Instant),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Motor {
    active: bool,
    pub(crate) music_active: bool,
    chime: Option<Instant>,
    pub(crate) music_status: String,
    tab: usize,
    pid: usize,
    draft: Option<usize>,
    mode: Option<usize>,
    pending: Option<(usize, Instant)>,
    enabled: bool,
    starting: Option<Instant>,
    error: u32,
    pub(crate) wave_state: WaveState,
    sample: Option<[f32; 9]>,
    poll: [Option<Instant>; 3],
    params: [Parameter; 21],
    readable: Option<bool>,
    declared: [bool; 21],
    requests: VecDeque<Request>,
    pub(crate) info: BTreeMap<String, String>,
    pub(crate) info_seq: u64,
    can: Can,
    pending_id: Option<(u32, Instant)>,
    notice: String,
    messages: VecDeque<String>,
    reset_fields: bool,
}

impl Motor {
    fn reset(&mut self, active: bool) {
        let filter = self.can.filter;
        *self = Self {
            active,
            reset_fields: true,
            ..Default::default()
        };
        self.can.filter = filter;
        self.can.filter_mode = filter.mode;
        self.can.filter_ext = filter.ext;
    }

    fn notice(&mut self, message: impl Into<String>) {
        self.notice = message.into();
        if self.messages.len() >= 32 {
            self.messages.pop_front();
        }
        self.messages.push_back(self.notice.clone());
    }
    fn chosen(&self) -> Option<usize> {
        self.draft.or(self.mode)
    }
    fn confirmed(&self) -> bool {
        self.active && self.pending.is_none() && self.mode.is_some() && self.mode == self.chosen()
    }
    fn can_start(&self) -> bool {
        self.confirmed()
            && self.mode != Some(0)
            && !self.enabled
            && self.starting.is_none()
            && self.error == 0
    }
    fn feedback(&mut self, mode: Option<u32>) {
        self.mode = mode.map(|x| x as usize).filter(|&x| x < MODES.len());
        if self.pending.is_some_and(|(m, _)| self.mode == Some(m)) {
            self.pending = None;
            self.notice.clear();
        }
        if self.mode == self.draft {
            self.draft = None;
        }
    }
    fn set_id(&mut self, id: u32) {
        self.info.insert("ID".into(), id.to_string());
        if self.pending_id.is_some_and(|(v, _)| v == id) {
            self.pending_id = None;
        }
    }
    fn busy(&self, i: usize) -> bool {
        self.requests.iter().any(|r| r.index == i)
    }
    pub(crate) fn wave_active(&self) -> bool {
        matches!(self.wave_state, WaveState::Active)
    }
    pub(crate) fn wave_busy(&self) -> bool {
        matches!(self.wave_state, WaveState::Starting(_) | WaveState::Stopping(_))
    }
    pub(crate) fn request_wave(&mut self, start: bool, now: Instant) -> bool {
        if self.wave_busy() {
            return false;
        }
        let deadline = now + Duration::from_millis(2500);
        self.wave_state = if start {
            WaveState::Starting(deadline)
        } else {
            WaveState::Stopping(deadline)
        };
        true
    }
    pub(crate) fn note_wave_sample(&mut self) {
        if matches!(self.wave_state, WaveState::Starting(_)) {
            self.wave_state = WaveState::Active;
            self.notice.clear();
        }
    }
    fn queue(&mut self, i: usize, value: Option<f64>, now: Instant) {
        let p = &mut self.params[i];
        p.verify = None;
        if value.is_some() {
            p.sent = value;
        }
        p.state = if value.is_some() {
            "等待应答"
        } else {
            "读取中"
        }
        .into();
        self.requests.push_back(Request {
            index: i,
            write: value.is_some(),
            end: now + Duration::from_millis(1200),
        });
    }
    fn tick(&mut self, now: Instant) -> Vec<String> {
        let mut commands = Vec::new();
        if !self.active {
            return commands;
        }
        if self.pending.is_some_and(|(_, end)| now >= end) {
            self.mode = None;
            self.pending = None;
            self.notice("模式确认超时，请刷新设备状态");
        }
        if self.pending_id.is_some_and(|(_, end)| now >= end) {
            self.pending_id = None;
            self.notice("CAN ID 保存未确认");
        }
        if self.starting.is_some_and(|end| now >= end) {
            self.starting = None;
            self.notice("FOC 启动未确认，请核实设备状态");
        }
        match self.wave_state {
            WaveState::Starting(end) if now >= end => {
                self.wave_state = WaveState::Failed("采样开启超时".into());
                self.notice("采样开启未确认，请检查设备");
            }
            WaveState::Stopping(end) if now >= end => {
                self.wave_state = WaveState::Failed("采样停止超时".into());
                self.notice("采样停止未确认，请检查设备");
            }
            _ => {}
        }
        while self.requests.front().is_some_and(|r| now >= r.end) {
            if let Some(r) = self.requests.pop_front() {
                self.params[r.index].state = "应答超时".into();
            }
        }
        for i in 0..self.params.len() {
            if self.params[i].verify.is_some_and(|t| now >= t) {
                self.params[i].verify = None;
                if self.readable != Some(false) && !self.busy(i) {
                    commands.push(format!("GET_PARAM:{}", PARAMS[i]));
                }
            }
        }
        for (i, (interval, batch)) in [
            (200, &["GET_STATUS"][..]),
            (1000, &["GET_CAN_STATUS", "GET_MODE"][..]),
            (2000, &["GET_ZERO_STATUS"][..]),
        ]
        .iter()
        .enumerate()
        {
            if self.poll[i].is_none_or(|t| now >= t) {
                commands.extend(batch.iter().map(|s| s.to_string()));
                self.poll[i] = Some(now + Duration::from_millis(*interval));
            }
        }
        commands
    }
    fn connected(&mut self, now: Instant) {
        self.reset(true);
        self.poll = [200, 1000, 2000].map(|ms| Some(now + Duration::from_millis(ms)));
    }
    pub(crate) fn receive(&mut self, line: &str) -> Option<Vec<f32>> {
        if !self.active && !self.music_active {
            return None;
        }
        let data = Fields::parse(line)?;
        if self.music_active {
            match (data.kind.as_str(), data.message()) {
                ("OK", "MUSIC_REQUESTED") => self.music_status = "设备已接收播放请求".into(),
                ("OK", "STOP_REQUESTED") => self.music_status = "设备已接收停止请求".into(),
                ("ERROR", _) => self.music_status = line.trim().into(),
                ("MUSIC" | "MUSIC_STATUS", _) => self.music_status = line.trim().into(),
                _ => {}
            }
            return None;
        }
        self.process(&data)
    }
}

fn pack(commands: &[&str]) -> Vec<u8> {
    let mut bytes = commands.join("\n").into_bytes();
    bytes.push(b'\n');
    bytes
}

impl Rotor {
    fn motor_send(&mut self, commands: &[&str]) -> bool {
        if commands.is_empty() || !self.serial_online() || !self.motor_mode || !self.motor.active {
            return false;
        }
        if self.send_bytes(pack(commands)) {
            true
        } else {
            self.motor.notice("指令发送失败");
            false
        }
    }
    pub(crate) fn motor_connected(&mut self, _cx: &mut Context<Self>) {
        if self.serial_online() && self.motor_mode {
            self.leave_music();
            self.motor.connected(Instant::now());
            self.motor_send(&SNAPSHOT);
        }
    }
    pub(crate) fn motor_disconnect(&mut self) {
        if self.connected && self.motor.active && !self.send_bytes(pack(&STOP)) {
            self.log("停机命令发送失败，请检查设备");
        }
        if self.motor.active {
            self.motor.reset(false);
        }
    }
    pub(crate) fn leave_music(&mut self) {
        if self.motor.music_active {
            if self.connected && !self.send_bytes(pack(&["MUSIC_STOP"])) {
                self.log("音乐停止命令发送失败");
            }
            self.motor.music_active = false;
            self.motor.music_status.clear();
            self.motor.chime = None;
        }
    }
    pub(crate) fn motor_tick(&mut self, cx: &mut Context<Self>) {
        if self.motor.chime.is_some() {
            if self
                .motor
                .chime
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(440))
            {
                self.motor.chime = None;
            }
            cx.notify();
        }
        while let Some(msg) = self.motor.messages.pop_front() {
            self.log(msg);
        }
        if !self.motor.active || !self.serial_online() || !self.motor_mode {
            return;
        }
        let now = Instant::now();
        let list = self.motor.tick(now);
        if !list.is_empty() {
            if self.motor_send(&list.iter().map(String::as_str).collect::<Vec<_>>()) {
                for cmd in list {
                    if let Some(name) = cmd.strip_prefix("GET_PARAM:")
                        && let Some(index) = PARAMS.iter().position(|&p| p == name)
                    {
                        self.motor.queue(index, None, now);
                    }
                }
            }
            cx.notify();
        }
    }
}
