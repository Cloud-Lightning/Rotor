use super::*;
use crate::{accent, btn, col, ink, muted, row, surface};
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::Button,
        input::{Input, InputEvent, InputState},
    },
    *,
};

#[derive(Clone, Copy)]
enum Action {
    Enable,
    Refresh,
    Tab(usize),
    Draft(usize),
    Apply,
    Loop(usize),
    Read,
    Zero,
    Write,
    Wave,
    Start,
    Stop,
    Info,
    Save(usize),
    Here,
    Bus,
    FilterMode(usize),
    Extended,
    Filter,
    Flag(usize),
    Transmit,
    Music(bool),
}
const SAVES: [&str; 3] = ["SAVE_CAN_ID", "SAVE_ZERO", "SAVE_USER_ZERO"];
const NAMES: [&str; 6] = [
    "D 轴电流",
    "Q 轴电流",
    "目标速度",
    "目标位置 · rad",
    "目标转矩",
    "开环步进 · °",
];

fn action(
    cx: &mut Context<Rotor>,
    id: impl Into<ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
    a: Action,
) -> Button {
    btn(id, label, primary)
        .small()
        .disabled(!enabled)
        .on_click(cx.listener(move |this, _, window, cx| {
            if enabled {
                this.motor_action(a, window, cx);
                cx.notify();
            }
        }))
}
fn line(dark: bool, title: &str, value: impl Into<String>) -> Div {
    row()
        .w_full()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_shrink_0()
                .text_color(muted(dark))
                .child(title.to_owned()),
        )
        .child(
            div()
                .min_w_0()
                .text_right()
                .text_color(ink(dark))
                .child(value.into()),
        )
}
pub(super) fn num(v: f64) -> String {
    format!("{v:?}")
}
pub(super) fn save_value(i: usize, text: &str) -> Option<u32> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok().filter(|n| {
        if i == 0 {
            (1..=6).contains(n)
        } else {
            *n <= 65535
        }
    })
}

impl Rotor {
    fn motor_input(
        &mut self,
        key: &str,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let subscribe = !self.inputs.contains_key(key);
        let input = self.input(key, initial, window, cx);
        if subscribe {
            cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        input
    }
    fn motor_group(&self) -> std::ops::Range<usize> {
        group(
            self.motor.chosen(),
            (self.motor.tab == 1).then_some(self.motor.pid),
        )
    }
    fn editor_open(&self) -> bool {
        self.serial_online()
            && self.motor.active
            && self.motor.pending.is_none()
            && ((self.motor.tab == 0 && self.motor.confirmed())
                || (self.motor.tab == 1 && self.motor.mode.is_some()))
            && !self.motor_group().any(|i| self.motor.busy(i))
    }
    fn submit_motor(&mut self, read: bool, zero: bool, cx: &App) {
        if !self.editor_open() || (read && self.motor.readable == Some(false)) {
            return;
        }
        let group = self.motor_group();
        let mut batch = Vec::new();
        let mut values = Vec::new();
        for i in group.clone() {
            let key = PARAMS[i];
            if read {
                batch.push(format!("GET_PARAM:{key}"));
                values.push(None);
            } else {
                let Some(v) = (if zero {
                    Some(0.0)
                } else {
                    number(&self.value(key, cx))
                }) else {
                    self.motor.notice("请填写完整的有限数值");
                    return;
                };
                batch.push(format!("SET_PARAM:{key}={}", num(v)));
                values.push(Some(v));
            }
        }
        if self.motor_send(&batch.iter().map(String::as_str).collect::<Vec<_>>()) {
            let now = Instant::now();
            for (i, v) in group.zip(values) {
                self.motor.queue(i, v, now);
            }
        }
    }
    fn motor_action(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        use self::Action::*;
        match a {
            Enable => self.enable_motor(true, cx),
            Refresh => {
                self.motor_send(&["GET_STATUS", "GET_MODE"]);
            }
            Tab(i) => {
                if i == 1 && self.motor.tab != 1 {
                    self.motor.pid = match self.motor.mode {
                        Some(4) => 2,
                        Some(5) => 4,
                        Some(6) => 3,
                        _ => 0,
                    };
                }
                self.motor.tab = i;
            }
            Draft(i) if self.motor.pending.is_none() => self.motor.draft = Some(i),
            Apply if self.motor.pending.is_none() && !self.motor.confirmed() => {
                if let Some(m) = self.motor.chosen()
                    && self.motor_send(&[&format!("SET_MODE:{m}")])
                {
                    self.motor.pending = Some((m, Instant::now() + Duration::from_millis(2500)));
                }
            }
            Loop(i) => self.motor.pid = i,
            Read => self.submit_motor(true, false, cx),
            Zero => self.submit_motor(false, true, cx),
            Write => self.submit_motor(false, false, cx),
            Wave => {
                if self.motor.wave_busy() {
                    return;
                }
                let stop = self.motor.wave_active();
                if self.motor_send(if stop { &STOP[..2] } else { &["START_WAVE"] }) {
                    self.motor.request_wave(!stop, Instant::now());
                } else {
                    self.motor.wave_state = WaveState::Failed("发送失败".into());
                }
            }
            Start if self.motor.can_start() => {
                if self.motor_send(&["START_FOC"]) {
                    self.motor.starting = Some(Instant::now() + Duration::from_millis(2500));
                }
            }
            Stop => {
                self.motor_send(&["STOP_FOC"]);
            }
            Info => {
                self.motor_send(&["GET_INFO", "GET_ZERO_STATUS", "GET_CAN_STATUS"]);
            }
            Save(i) => {
                let key = SAVES[i];
                if let Some(value) = save_value(i, &self.value(key, cx))
                    && self.motor_send(&[&format!("{key}:{value}")])
                {
                    if i == 0 {
                        self.motor.pending_id =
                            Some((value, Instant::now() + Duration::from_millis(2500)));
                    }
                    self.set_value(key, "", window, cx);
                }
            }
            Here => {
                self.motor_send(&["SAVE_USER_ZERO"]);
            }
            Bus => {
                self.motor_send(&["GET_CAN_STATUS"]);
            }
            FilterMode(i) => self.motor.can.filter_mode = i,
            Extended => self.motor.can.filter_ext = !self.motor.can.filter_ext,
            Filter => {
                let mode = self.motor.can.filter_mode;
                match can::Filter::parse(
                    mode,
                    &self.value("can_first", cx),
                    &self.value("can_last", cx),
                    mode != 0 && self.motor.can.filter_ext,
                ) {
                    Ok(filter) => {
                        if self.motor_send(&[&filter.command(), "GET_CAN_STATUS"]) {
                            self.motor.can.filter = filter;
                            self.motor.can.applied = false;
                            self.motor.notice.clear();
                        }
                    }
                    Err(e) => self.motor.notice(e.to_string()),
                }
            }
            Flag(i) => {
                let flags = &mut self.motor.can.flags;
                flags[i] = !flags[i];
                if !flags[0] {
                    flags[1] = false;
                }
            }
            Transmit => {
                match self
                    .motor
                    .can
                    .tx(&self.value("can_tx", cx), &self.value("can_data", cx))
                {
                    Ok(cmd) => {
                        if self.motor_send(&[&cmd]) {
                            self.motor.can.sent(&cmd);
                            self.motor.notice.clear();
                        }
                    }
                    Err(e) => self.motor.notice(e.to_string()),
                }
            }
            Music(play) if self.serial_online() && self.motor.music_active && !self.motor_mode => {
                if self.send_bytes(pack(&[if play { "MUSIC_PLAY" } else { "MUSIC_STOP" }])) {
                    self.motor.chime = play.then(Instant::now);
                    self.motor.music_status = if play {
                        "播放请求已发送"
                    } else {
                        "停止请求已发送"
                    }
                    .into();
                } else {
                    self.motor.music_status = "发送失败".into();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn motor_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.settings.dark;
        let online = self.motor.active && self.motor_mode && self.serial_online();
        if self.motor.reset_fields {
            for key in PARAMS
                .into_iter()
                .chain(SAVES)
                .chain(["can_tx", "can_data"])
            {
                if !self.value(key, cx).is_empty() {
                    self.set_value(key, "", window, cx);
                }
            }
            self.motor.reset_fields = false;
        }
        let mut root = col()
            .size_full()
            .min_h_0()
            .p_3()
            .gap_3()
            .text_size(px(13.))
            .bg(surface(dark))
            .text_color(ink(dark));
        if !online {
            root = root.child(action(
                cx,
                "motor-enable",
                if self.serial_online() {
                    "启用电机协议"
                } else {
                    "等待串口连接"
                },
                true,
                self.serial_online(),
                Action::Enable,
            ));
        }
        let m = &self.motor;
        let heading = m.mode.map_or("等待设备", |i| MODES[i]);
        let state = if !online || m.mode.is_none() {
            "—".into()
        } else if m.error != 0 {
            format!("故障 {}", m.error)
        } else if m.enabled {
            "已使能".into()
        } else if m.starting.is_some() {
            "等待启动应答".into()
        } else {
            "已停机".into()
        };
        root = root.child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                )
                .child(
                    div()
                        .text_color(if m.error != 0 {
                            rgb(0xe04b5a).into()
                        } else {
                            muted(dark)
                        })
                        .child(state),
                )
                .child(action(
                    cx,
                    "motor-refresh",
                    "刷新",
                    false,
                    online,
                    Action::Refresh,
                )),
        );
        for pair in [
            [("速度", 3, 2), ("位置 · rad", 6, 3)],
            [("母线 · V", 4, 2), ("温度 · °C", 7, 1)],
        ] {
            let mut r = row().gap_3();
            for (label, index, digits) in pair {
                let value = m
                    .sample
                    .map_or("—".to_string(), |s| format!("{:.*}", digits, s[index]));
                r = r.child(div().flex_1().child(line(dark, label, value)));
            }
            root = root.child(r);
        }
        let mut tabs = row().gap_1();
        for (i, label) in ["控制", "PID", "设备", "CAN"].into_iter().enumerate() {
            tabs = tabs.child(
                action(
                    cx,
                    ("motor-tab", i),
                    label,
                    m.tab == i,
                    true,
                    Action::Tab(i),
                )
                .flex_1(),
            );
        }
        let tab = m.tab;
        let content = match tab {
            0 | 1 => self.motor_editor(window, cx, online),
            2 => self.device_details(window, cx, online),
            _ => self.can_details(window, cx, online),
        };
        root = root.child(tabs).child(
            div()
                .id(("motor-scroll", tab))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(content.pb_3()),
        );
        let m = &self.motor;
        if !m.notice.is_empty() {
            root = root.child(
                div()
                    .text_color(rgb(0xe06452))
                    .text_size(px(12.))
                    .child(m.notice.clone()),
            );
        }
        root.child(
            row()
                .gap_2()
                .flex_shrink_0()
                .child(action(
                    cx,
                    "motor-wave",
                    match &m.wave_state {
                        WaveState::Idle => "开始采样",
                        WaveState::Starting(_) => "开启中…",
                        WaveState::Active => "停止采样",
                        WaveState::Stopping(_) => "停止中…",
                        WaveState::Failed(_) => "重试采样",
                    },
                    m.wave_active(),
                    online && !m.wave_busy(),
                    Action::Wave,
                ))
                .child(
                    action(
                        cx,
                        "motor-start",
                        "启动 FOC",
                        true,
                        online && m.can_start(),
                        Action::Start,
                    )
                    .flex_1(),
                )
                .child(
                    action(cx, "motor-stop", "停止", false, online, Action::Stop)
                        .text_color(rgb(0xe04b5a)),
                ),
        )
        .into_any_element()
    }

    fn motor_editor(&mut self, window: &mut Window, cx: &mut Context<Self>, online: bool) -> Div {
        let dark = self.settings.dark;
        let m = &self.motor;
        let pid = m.tab == 1;
        let mut panel = col().gap_3().w_full();
        if pid {
            panel = panel.child(line(dark, "PID 回路", LOOPS[m.pid]));
            let mut r = row().gap_1();
            for (i, name) in ["Id", "Iq", "速度", "位置", "转矩"].into_iter().enumerate() {
                r = r.child(
                    action(
                        cx,
                        ("motor-pid", i),
                        name,
                        i == m.pid,
                        true,
                        Action::Loop(i),
                    )
                    .flex_1(),
                );
            }
            panel = panel.child(r);
        } else {
            let pending = m.pending.is_some();
            panel = panel.child(line(
                dark,
                "控制模式",
                if m.confirmed() {
                    "设备已确认"
                } else if pending {
                    "等待设备应答"
                } else {
                    "待选择"
                },
            ));
            for range in [0..3, 3..7] {
                let mut r = row().gap_1();
                for i in range {
                    r = r.child(
                        action(
                            cx,
                            ("motor-mode", i),
                            MODES[i],
                            m.chosen() == Some(i),
                            !pending,
                            Action::Draft(i),
                        )
                        .flex_1(),
                    );
                }
                panel = panel.child(r);
            }
            if !m.confirmed() {
                panel = panel.child(action(
                    cx,
                    "motor-apply",
                    if pending {
                        "等待设备确认"
                    } else {
                        "切换模式"
                    },
                    true,
                    online && !pending && m.chosen().is_some(),
                    Action::Apply,
                ));
            }
        }
        let group = self.motor_group();
        if group.is_empty() {
            return panel.child(
                div()
                    .text_color(muted(dark))
                    .child(if m.chosen().is_none() {
                        "请选择控制模式"
                    } else {
                        "当前模式无需设置目标量"
                    }),
            );
        }
        let open = self.editor_open();
        let busy = group.clone().any(|i| m.busy(i));
        let readable = m.readable != Some(false);
        let mut valid = true;
        panel = panel.child(line(dark, "参数 / 设备值", "输入值"));
        for i in group {
            let key = PARAMS[i];
            let label = NAMES
                .get(i)
                .copied()
                .unwrap_or_else(|| key.rsplit('_').next().unwrap());
            let field = self.motor_input(key, "", window, cx);
            valid &= number(&self.value(key, cx)).is_some();
            let p = &self.motor.params[i];
            let device = p.device.map_or("—".into(), num);
            panel = panel.child(
                row()
                    .gap_2()
                    .child(div().flex_1().child(line(dark, label, device)))
                    .child(
                        div()
                            .w(px(103.))
                            .child(Input::new(&field).small().disabled(!open)),
                    ),
            );
            if !p.state.is_empty() {
                panel = panel.child(
                    line(
                        dark,
                        &p.sent
                            .map_or(String::new(), |v| format!("最近下发  {}", num(v))),
                        p.state.clone(),
                    )
                    .text_size(px(12.)),
                );
            }
        }
        if !readable {
            panel = panel.child(div().text_color(muted(dark)).child("固件未开放参数回读"));
        }
        let mut tools = row().gap_2().child(action(
            cx,
            "motor-read",
            "读取",
            false,
            open && readable,
            Action::Read,
        ));
        if !pid {
            tools = tools.child(action(
                cx,
                "motor-zero",
                "目标归零",
                false,
                open,
                Action::Zero,
            ));
        }
        panel = panel.child(
            tools.child(
                action(
                    cx,
                    "motor-write",
                    if busy {
                        "等待应答"
                    } else if pid {
                        "写入 PID"
                    } else {
                        "下发目标"
                    },
                    true,
                    open && valid,
                    Action::Write,
                )
                .flex_1(),
            ),
        );
        if !pid {
            let feedback = match (self.motor.mode, self.motor.sample) {
                (Some(3), Some(s)) => format!("Ia  {:.3} A", s[0]),
                (Some(5), Some(s)) => format!("{:.3}", s[5]),
                (Some(6), Some(s)) => format!("{:.3} rad", s[6]),
                (Some(2 | 4), Some(s)) => format!("{:.3}", s[3]),
                _ => "—".into(),
            };
            panel = panel.child(line(dark, "当前反馈", feedback));
        }
        panel
    }

    fn device_details(&mut self, window: &mut Window, cx: &mut Context<Self>, online: bool) -> Div {
        let dark = self.settings.dark;
        let mut pane = col().gap_2();
        let info = |key: &str| {
            self.motor
                .info
                .get(key)
                .cloned()
                .unwrap_or_else(|| "—".into())
        };
        pane = pane
            .child(line(dark, "设备", info("NAME")))
            .child(line(dark, "固件版本", info("VER")))
            .child(line(
                dark,
                "构建时间",
                format!("{}  {}", info("DATE"), info("TIME")),
            ))
            .child(line(dark, "Git", info("HASH")))
            .child(line(
                dark,
                "Flash / RAM",
                format!("{} / {}", info("FLASH"), info("RAM")),
            ))
            .child(line(
                dark,
                "协议",
                if info("NAME").eq_ignore_ascii_case("G431_FOC") {
                    "G431_FOC CDC"
                } else {
                    "CDC / JSON"
                },
            ))
            .child(line(
                dark,
                "目标写入",
                "Id · Iq · 速度 · 位置 · 转矩 · 步进",
            ))
            .child(line(dark, "PID 回路", LOOPS.join(" · ")))
            .child(line(
                dark,
                "固件声明写项",
                self.motor
                    .declared
                    .iter()
                    .filter(|v| **v)
                    .count()
                    .to_string(),
            ))
            .child(line(
                dark,
                "参数回读",
                match self.motor.readable {
                    Some(true) => "支持",
                    Some(false) => "不支持",
                    None => "待查询",
                },
            ))
            .child(line(
                dark,
                "编码器原始值",
                self.motor.sample.map_or("—".into(), |v| v[8].to_string()),
            ))
            .child(action(
                cx,
                "motor-info",
                "刷新设备信息",
                false,
                online,
                Action::Info,
            ));
        for (i, (label, key)) in [("CAN ID", "ID"), ("机械零点", "MECH"), ("用户零点", "USER")]
            .into_iter()
            .enumerate()
        {
            let mut value = self
                .motor
                .info
                .get(key)
                .cloned()
                .unwrap_or_else(|| "—".into());
            if i == 0
                && let Some((id, _)) = self.motor.pending_id
            {
                value = format!("{value}  →  {id} 待确认");
            }
            let input = self.motor_input(SAVES[i], "", window, cx);
            let valid = save_value(i, &self.value(SAVES[i], cx)).is_some();
            pane = pane.child(line(dark, label, value)).child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .text_color(muted(dark))
                            .text_size(px(12.))
                            .child(if i == 0 { "1 – 6" } else { "0 – 65535" }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&input).small().disabled(!online)),
                    )
                    .child(action(
                        cx,
                        ("motor-save", i),
                        "保存",
                        false,
                        online && valid && (i != 0 || self.motor.pending_id.is_none()),
                        Action::Save(i),
                    )),
            );
        }
        pane.child(action(
            cx,
            "motor-here",
            "设当前位置为用户零点",
            false,
            online,
            Action::Here,
        ))
    }

    fn can_details(&mut self, window: &mut Window, cx: &mut Context<Self>, online: bool) -> Div {
        let dark = self.settings.dark;
        let first = self.motor_input("can_first", "0x123", window, cx);
        let last = self.motor_input("can_last", "0x12F", window, cx);
        let tx = self.motor_input("can_tx", "", window, cx);
        let bytes = self.motor_input("can_data", "", window, cx);
        let bus = &self.motor.can;
        let value = |key: &str| bus.values.get(key).map_or("—", String::as_str);
        let mut pane = col()
            .gap_2()
            .child(line(dark, "总线状态", value("BUS")))
            .child(line(
                dark,
                "CAN ID",
                self.motor.info.get("ID").map_or("—", String::as_str),
            ));
        for (label, a, b) in [
            ("接收 / 发送", "RX", "TX"),
            ("经典帧", "RXC", "TXC"),
            ("FD 帧", "RXF", "TXF"),
            ("字节", "RXB", "TXB"),
            ("队列 / 丢弃", "TXQ", "TXQD"),
        ] {
            pane = pane.child(line(dark, label, format!("{} / {}", value(a), value(b))));
        }
        let filter = bus.filter;
        pane = pane
            .child(line(dark, "错误", value("ERR")))
            .child(line(
                dark,
                "最近一帧",
                format!("{} · {} · {}", value("DIR"), value("LID"), value("FLAGS")),
            ))
            .child(line(
                dark,
                "长度 / DLC",
                format!("{} / {}", value("LEN"), value("DLC")),
            ))
            .child(line(dark, "数据", value("DATA")))
            .child(line(
                dark,
                "接收过滤",
                if filter.mode == 0 {
                    "全部".into()
                } else {
                    format!(
                        "{}  0x{:X} – 0x{:X}",
                        if filter.ext { "EXT" } else { "STD" },
                        filter.first,
                        filter.last
                    )
                },
            ))
            .child(line(
                dark,
                "硬件过滤",
                format!(
                    "{}  ·  {}",
                    value("HWF"),
                    if bus.applied {
                        "已回读"
                    } else {
                        "未确认"
                    }
                ),
            ))
            .child(line(
                dark,
                "过滤丢弃",
                format!(
                    "{} · {} · {} B",
                    value("FDROP"),
                    value("FLID"),
                    value("FLEN")
                ),
            ))
            .child(line(dark, "匹配结果", value("MATCH")))
            .child(action(
                cx,
                "motor-bus",
                "读取 CAN",
                false,
                online,
                Action::Bus,
            ))
            .child(
                div()
                    .mt_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("接收过滤"),
            );
        let mut r = row().gap_1();
        for (i, name) in ["全部", "指定", "范围"].into_iter().enumerate() {
            r = r.child(
                action(
                    cx,
                    ("filter", i),
                    name,
                    bus.filter_mode == i,
                    true,
                    Action::FilterMode(i),
                )
                .flex_1(),
            );
        }
        pane = pane
            .child(r)
            .child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&first).small().disabled(bus.filter_mode == 0)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&last).small().disabled(bus.filter_mode != 2)),
                    ),
            )
            .child(
                row()
                    .gap_2()
                    .child(action(
                        cx,
                        "filter-ext",
                        "EXT",
                        bus.filter_ext,
                        bus.filter_mode != 0,
                        Action::Extended,
                    ))
                    .child(
                        action(
                            cx,
                            "apply-filter",
                            "应用过滤",
                            false,
                            online,
                            Action::Filter,
                        )
                        .flex_1(),
                    ),
            )
            .child(
                div()
                    .mt_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("发送帧"),
            )
            .child(
                row()
                    .gap_2()
                    .child("CAN ID")
                    .child(div().flex_1().child(Input::new(&tx).small())),
            )
            .child(
                row().gap_2().child("十六进制").child(
                    div()
                        .flex_1()
                        .child(Input::new(&bytes).small().disabled(bus.flags[3])),
                ),
            );
        let mut flags = row().gap_1();
        for (i, label) in ["FD", "BRS", "EXT", "RTR"].into_iter().enumerate() {
            let enabled = match i {
                0 => !bus.flags[3],
                1 => bus.flags[0],
                3 => !bus.flags[0],
                _ => true,
            };
            flags = flags.child(
                action(
                    cx,
                    ("can-flag", i),
                    label,
                    bus.flags[i],
                    enabled,
                    Action::Flag(i),
                )
                .flex_1(),
            );
        }
        pane.child(flags).child(action(
            cx,
            "motor-tx",
            "发送 CAN",
            true,
            online && !self.value("can_tx", cx).is_empty(),
            Action::Transmit,
        ))
    }

    pub(crate) fn music_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.settings.dark;
        let online = self.serial_online() && !self.motor_mode && !self.motor.active;
        self.motor.music_active = online;
        let progress = self
            .motor
            .chime
            .map(|t| (t.elapsed().as_secs_f32() / 0.44).min(1.0));
        let mut tones = row().gap_3().w_full();
        for (j, (hz, color)) in [(410, 0x4487df), (590, 0x20a88b), (760, 0xdf6c82)]
            .into_iter()
            .enumerate()
        {
            let mut wave = row().h(px(86.)).w_full().gap(px(3.));
            for i in 0..24 {
                let x = i as f32 / 24.;
                let h = 6.
                    + 59.
                        * (std::f32::consts::PI * x).sin()
                        * (0.2 + 0.8 * (i as f32 * hz as f32 / 1550.).sin().abs());
                let shade = if progress.is_some_and(|v| v * 3. > j as f32 + x) {
                    accent()
                } else {
                    rgb(color).into()
                };
                wave = wave.child(div().flex_1().h(px(h)).rounded(px(2.)).bg(shade));
            }
            tones = tones.child(
                col()
                    .flex_1()
                    .items_center()
                    .gap_1()
                    .child(wave)
                    .child(div().text_color(muted(dark)).child(format!("{hz} Hz"))),
            );
        }
        let status = if !online {
            "等待 USB 串口连接"
        } else if self.motor.music_status.is_empty() {
            "就绪"
        } else {
            self.motor.music_status.as_str()
        };
        let card = col()
            .w_full()
            .max_w(px(612.))
            .bg(surface(dark))
            .rounded(px(24.))
            .p_6()
            .gap_5()
            .text_size(px(14.))
            .text_color(ink(dark))
            .child(
                row()
                    .gap_3()
                    .child(
                        row()
                            .size(px(54.))
                            .rounded(px(16.))
                            .justify_center()
                            .bg(rgb(0xea4c73))
                            .text_color(rgb(0xffffff))
                            .child(crate::icon("music-2").size(px(29.))),
                    )
                    .child(
                        col()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("三音提示"),
                            )
                            .child(
                                div()
                                    .text_color(muted(dark))
                                    .child("GB4310 音乐专项固件    ·    USB CDC"),
                            ),
                    )
                    .child(div().text_color(muted(dark)).child("0.44 s")),
            )
            .child(tones)
            .child(
                row()
                    .gap_3()
                    .child(
                        action(
                            cx,
                            "music-play",
                            "播放一次",
                            true,
                            online && progress.is_none(),
                            Action::Music(true),
                        )
                        .flex_1()
                        .h(px(38.)),
                    )
                    .child(
                        action(
                            cx,
                            "music-stop",
                            "停止",
                            false,
                            online,
                            Action::Music(false),
                        )
                        .flex_1()
                        .h(px(38.)),
                    ),
            )
            .child(
                div()
                    .text_center()
                    .text_color(muted(dark))
                    .child(status.to_owned()),
            );
        col()
            .size_full()
            .items_center()
            .justify_center()
            .p_5()
            .child(card)
            .into_any_element()
    }
}
