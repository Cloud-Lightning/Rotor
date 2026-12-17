//! Workbench terminal. Keep raw bytes until a visible row needs formatting.
use crate::{DropdownMenu, Page, Rotor, accent, btn, col, glass_float, icon, ink, muted, rim_color, row, settings::Shortcut, surface, tool};
use gpui_kit::{
    base::Scrollbar,
    component::{Disableable, Sizable, input::Input},
    prelude::*,
    *,
};
use std::{
    collections::VecDeque,
    fmt::Write,
    rc::Rc,
    time::{Duration, Instant},
};

const FORMATS: [&str; 4] = ["文本", "HEX", "DEC", "日志"];
const DIRECTIONS: [&str; 3] = ["全部", "RX", "TX"];
const ENDINGS: [&str; 4] = ["无", "LF", "CR", "CRLF"];
const LOG: usize = 3;
const LIMIT: usize = 256;

struct Entry {
    stamp: SharedString,
    kind: &'static str,
    data: Box<[u8]>,
}

fn numeric(data: &[u8], hex: bool) -> String {
    let mut text = String::with_capacity(data.len() * 4);
    for (i, byte) in data.iter().enumerate() {
        if i > 0 {
            text.push(' ');
        }
        if hex {
            let _ = write!(text, "{byte:02X}");
        } else {
            let _ = write!(text, "{byte}");
        }
    }
    text
}

impl Entry {
    fn body(&self, mode: usize) -> String {
        match mode {
            1 | 2 => numeric(&self.data, mode == 1),
            _ => {
                let text = String::from_utf8_lossy(&self.data);
                if mode != LOG && (text.contains('\0') || text.matches('\u{fffd}').count() > 3) {
                    let n = self.data.len();
                    format!(
                        "[{n} B]  {}{}",
                        numeric(&self.data[..n.min(24)], true),
                        if n > 24 { " …" } else { "" }
                    )
                } else {
                    text.trim_end_matches(['\r', '\n'])
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                }
            }
        }
    }

    fn element(&self, mode: usize, time: bool, dark: bool) -> AnyElement {
        let color = match self.kind {
            "TX" => accent(),
            "RX" => rgb(if dark { 0x50d8ae } else { 0x078267 }).into(),
            _ => muted(dark),
        };
        row()
            .items_start()
            .gap(px(8.))
            .w_full()
            .pr(px(12.))
            .text_size(px(13.))
            .font_family("Consolas")
            .font_weight(FontWeight::NORMAL)
            .line_height(px(20.))
            .when(time, |r| {
                r.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(muted(dark))
                        .child(self.stamp.clone()),
                )
            })
            .child(div().flex_shrink_0().text_color(color).child(self.kind))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(ink(dark))
                    .child(self.body(mode)),
            )
            .into_any_element()
    }
}

#[derive(Default, Clone)]
struct History {
    io: VecDeque<Rc<Entry>>,
    logs: VecDeque<Rc<Entry>>,
}

impl History {
    fn entries_mut(&mut self, log: bool) -> &mut VecDeque<Rc<Entry>> {
        if log { &mut self.logs } else { &mut self.io }
    }
}

pub(crate) struct Terminal {
    pub(crate) periodic: Option<Instant>,
    interval: Duration,
    scheduled: Vec<u8>,
    live: History,
    paused: Option<History>,
    mode: usize,
    filter: usize,
    time: bool,
    commands: bool,
    list: ListState,
    visible: Rc<Vec<Rc<Entry>>>,
    dirty: bool,
    placeholder_hex: Option<bool>,
}

impl Default for Terminal {
    fn default() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(40.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            periodic: None,
            interval: Duration::from_secs(1),
            scheduled: Vec::new(),
            live: History::default(),
            paused: None,
            mode: 0,
            filter: 0,
            time: true,
            commands: false,
            list,
            visible: Rc::default(),
            dirty: true,
            placeholder_hex: None,
        }
    }
}

impl Terminal {
    pub(crate) fn push(&mut self, kind: &'static str, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let stamp: SharedString = chrono::Local::now()
            .format("%H:%M:%S%.3f")
            .to_string()
            .into();
        let log = kind == "LOG";
        let dest = self.live.entries_mut(log);
        for chunk in data.chunks(512) {
            if dest.len() >= LIMIT {
                dest.pop_front();
            }
            dest.push_back(Rc::new(Entry {
                stamp: stamp.clone(),
                kind,
                data: chunk.into(),
            }));
        }
        if self.paused.is_none() && (self.mode == LOG) == log {
            self.dirty = true;
        }
    }

    fn toggle_pause(&mut self) {
        if self.paused.take().is_none() {
            self.paused = Some(self.live.clone());
            self.list.set_follow_mode(FollowMode::Normal);
        } else {
            self.list.set_follow_mode(FollowMode::Tail);
            self.dirty = true;
        }
    }

    fn clear_visible(&mut self) {
        let log = self.mode == LOG;
        self.live.entries_mut(log).clear();
        if let Some(old) = &mut self.paused {
            old.entries_mut(log).clear();
        }
        self.dirty = true;
    }

    fn refresh(&mut self) {
        // Scroll away from the tail to inspect history, even as the ring rolls over.
        if self.paused.is_none() && !self.list.is_following_tail() {
            self.toggle_pause();
        }
        if !self.dirty {
            return;
        }
        let source = self.paused.as_ref().unwrap_or(&self.live);
        let logs = self.mode == LOG;
        let entries = if logs { &source.logs } else { &source.io };
        let filtered = entries
            .iter()
            .filter(|r| logs || self.filter == 0 || r.kind == DIRECTIONS[self.filter]);
        let items = Rc::make_mut(&mut self.visible);
        items.clear();
        items.extend(filtered.cloned());
        self.list.reset_with_uniform_height(items.len(), px(20.));
        self.list.scroll_to_end();
        self.dirty = false;
    }

    fn copy_text(&self) -> String {
        let mut text = String::new();
        for (i, entry) in self.visible.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            if self.time {
                text.push_str(&entry.stamp);
                text.push_str("  ");
            }
            text.push_str(entry.kind);
            text.push_str("  ");
            text.push_str(&entry.body(self.mode));
        }
        text
    }

    fn stream(&self, dark: bool) -> AnyElement {
        if self.visible.is_empty() {
            let msg = if self.mode == LOG {
                "暂无日志"
            } else if self.paused.is_some() {
                "显示已暂停"
            } else {
                "等待接收"
            };
            return row()
                .size_full()
                .justify_center()
                .items_center()
                .text_size(px(13.))
                .text_color(muted(dark))
                .child(msg)
                .into_any_element();
        }
        let entries = self.visible.clone();
        let mode = self.mode;
        let time = self.time;
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                list(self.list.clone(), move |index, _, _| {
                    entries[index].element(mode, time, dark)
                })
                .size_full(),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::vertical(&self.list)
                        .id("terminal-scroll")
                        .viewport_from_layout(),
                ),
            )
            .into_any_element()
    }
}

pub(crate) fn encode(text: &str, hex: bool, ending: &str) -> std::result::Result<Vec<u8>, &'static str> {
    let mut bytes = if hex {
        let mut out = Vec::with_capacity(text.len() / 2);
        for group in text.split_ascii_whitespace() {
            if !group.is_ascii()
                || !group.len().is_multiple_of(2)
                || !group.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("HEX 格式错误，请输入完整字节，例如 01 02 FF");
            }
            for i in (0..group.len()).step_by(2) {
                out.push(u8::from_str_radix(&group[i..i + 2], 16).map_err(|_| "HEX 格式错误")?);
            }
        }
        out
    } else {
        text.as_bytes().to_vec()
    };
    if bytes.is_empty() {
        return Err("请输入要发送的内容");
    }
    match ending {
        "LF" => bytes.push(b'\n'),
        "CR" => bytes.push(b'\r'),
        "CRLF" => bytes.extend_from_slice(b"\r\n"),
        _ => {}
    }
    Ok(bytes)
}

impl Rotor {
    fn terminal_online(&self) -> bool {
        self.connected
            && !self.update.busy()
            && !self.replaying
            && self.page == Page::Desk
            && !self.console_hidden
    }

    pub(crate) fn send_text(&mut self, cx: &mut Context<Self>) {
        if self.terminal.periodic.is_some() {
            return;
        }
        if !self.terminal_online() {
            self.log("当前连接不可发送");
            return;
        }
        match encode(
            &self.value("send", cx),
            self.settings.hex,
            &self.settings.ending,
        ) {
            Ok(bytes) => {
                self.send_bytes(bytes);
            }
            Err(err) => self.log(err),
        }
    }

    fn toggle_timer(&mut self, cx: &mut Context<Self>) {
        if self.terminal.periodic.take().is_some() {
            return;
        }
        if !self.terminal_online() {
            return;
        }
        let Ok(ms) = self.value("send-ms", cx).trim().parse::<u64>() else {
            self.log("定时间隔需为 50–60000 毫秒");
            return;
        };
        if !(50..=60000).contains(&ms) {
            self.log("定时间隔需为 50–60000 毫秒");
            return;
        }
        match encode(
            &self.value("send", cx),
            self.settings.hex,
            &self.settings.ending,
        ) {
            Ok(bytes) => {
                self.terminal.interval = Duration::from_millis(ms);
                self.terminal.scheduled = bytes;
                self.terminal.periodic = Some(Instant::now() + self.terminal.interval);
                self.terminal.commands = false;
            }
            Err(err) => self.log(err),
        }
    }

    pub(crate) fn periodic_tick(&mut self, cx: &mut Context<Self>) {
        let Some(deadline) = self.terminal.periodic else {
            return;
        };
        if !self.terminal_online() {
            self.terminal.periodic = None;
            cx.notify();
            return;
        }
        if Instant::now() < deadline {
            return;
        }
        // Never replay a backlog of sends after a slow frame or a suspended PC.
        let data = self.terminal.scheduled.clone();
        self.terminal.periodic = if self.send_bytes(data) {
            Some(Instant::now() + self.terminal.interval)
        } else {
            None
        };
        cx.notify();
    }

    fn remember_command(&mut self, cx: &mut Context<Self>) {
        let text = self.value("send", cx);
        if text.is_empty() || text.chars().count() > 1024 {
            self.log("快捷命令长度应为 1–1024 字符");
            return;
        }
        let item = Shortcut {
            text,
            hex: self.settings.hex,
            ending: self.settings.ending.clone(),
        };
        self.settings.shortcuts.retain(|other| other != &item);
        self.settings.shortcuts.insert(0, item);
        self.settings.shortcuts.truncate(8);
        self.dirty();
    }

    fn shortcuts_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let dark = self.settings.dark;
        let header = row()
            .items_center()
            .flex_shrink_0()
            .gap_2()
            .child(
                btn("save-command", "保存当前命令", false).on_click(cx.listener(|s, _, _, cx| {
                    s.remember_command(cx);
                    cx.notify();
                })),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(muted(dark))
                    .child(format!("{} / 8", self.settings.shortcuts.len())),
            )
            .child(div().flex_1())
            .child(
                tool("close-shortcuts", "x", "返回收发记录").on_click(cx.listener(
                    |s, _, _, cx| {
                        s.terminal.commands = false;
                        cx.notify();
                    },
                )),
            );
        let mut commands = col()
            .id("quick-commands")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (i, item) in self.settings.shortcuts.iter().enumerate() {
            let format = if item.hex { "HEX" } else { "文本" };
            commands =
                commands.child(
                    row()
                        .items_center()
                        .flex_shrink_0()
                        .gap_2()
                        .child(
                            row()
                                .id(("load-command", i))
                                .flex_1()
                                .min_w_0()
                                .h(px(28.))
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .rounded_md()
                                .hover(|r| r.bg(accent().opacity(0.09)))
                                .child(
                                    div()
                                        .w(px(90.))
                                        .text_size(px(12.))
                                        .text_color(muted(dark))
                                        .child(format!("{format} · {}", item.ending)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .child(item.text.clone()),
                                )
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if let Some(command) = s.settings.shortcuts.get(i).cloned() {
                                        s.set_value("send", &command.text, w, cx);
                                        s.settings.hex = command.hex;
                                        s.settings.ending = command.ending;
                                        s.terminal.commands = false;
                                        s.dirty();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(tool(("delete-command", i), "x", "移除快捷命令").on_click(
                            cx.listener(move |s, _, _, cx| {
                                if i < s.settings.shortcuts.len() {
                                    s.settings.shortcuts.remove(i);
                                    s.dirty();
                                    cx.notify();
                                }
                            }),
                        )),
                );
        }
        col()
            .size_full()
            .child(header)
            .child(commands)
            .into_any_element()
    }

    fn terminal_header(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.terminal;
        let dark = self.settings.dark;
        let paused = t.paused.is_some();
        let mut modes = row()
            .items_center()
            .rounded(px(8.))
            .p(px(2.))
            .bg(muted(dark).opacity(0.10));
        for (i, name) in FORMATS.into_iter().enumerate() {
            let active = t.mode == i && !t.commands;
            modes = modes.child(
                row()
                    .id(("terminal-format", i))
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .rounded(px(6.))
                    .h(px(23.))
                    .w(px(40.))
                    .text_size(px(12.))
                    .text_color(if active { accent() } else { muted(dark) })
                    .when(active, |r| r.bg(surface(dark)).shadow_sm())
                    .hover(|r| r.bg(surface(dark).opacity(0.8)))
                    .child(name)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.terminal.commands = false;
                        s.terminal.mode = i;
                        s.terminal.dirty = true;
                        cx.notify();
                    })),
            );
        }
        row()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(px(2.))
            .child(
                div()
                    .px(px(5.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("收发"),
            )
            .child(modes)
            .child(div().flex_1())
            .when(t.mode != LOG, |r| {
                r.child(
                    btn("terminal-filter", DIRECTIONS[t.filter], t.filter != 0)
                        .compact()
                        .tooltip("切换全部、仅接收或仅发送")
                        .on_click(cx.listener(|s, _, _, cx| {
                            let t = &mut s.terminal;
                            t.filter = (t.filter + 1) % DIRECTIONS.len();
                            t.dirty = true;
                            t.commands = false;
                            cx.notify();
                        })),
                )
            })
            .child(
                tool(
                    "terminal-time",
                    "clock",
                    if t.time {
                        "隐藏时间戳"
                    } else {
                        "显示时间戳"
                    },
                )
                .compact()
                .on_click(cx.listener(|s, _, _, cx| {
                    let t = &mut s.terminal;
                    t.time = !t.time;
                    t.dirty = true;
                    cx.notify();
                })),
            )
            .child(
                tool(
                    "terminal-follow",
                    if paused { "play" } else { "pause" },
                    if paused {
                        "恢复显示并跟随底部"
                    } else {
                        "暂停显示"
                    },
                )
                .compact()
                .on_click(cx.listener(|s, _, _, cx| {
                    s.terminal.toggle_pause();
                    cx.notify();
                })),
            )
            .child(
                tool("terminal-copy", "copy", "复制当前记录")
                    .compact()
                    .on_click(cx.listener(|s, _, _, cx| {
                        let text = s.terminal.copy_text();
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            s.notice = "已复制当前记录".into();
                            s.notice_at = Instant::now();
                            cx.notify();
                        }
                    })),
            )
            .child(
                tool("terminal-clear", "trash", "清空当前收发记录或日志")
                    .compact()
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.terminal.clear_visible();
                        cx.notify();
                    })),
            )
            .child(
                tool(
                    "terminal-expand",
                    if self.console_full {
                        "minimize-2"
                    } else {
                        "maximize-2"
                    },
                    "展开或还原收发区",
                )
                .compact()
                .on_click(cx.listener(|s, _, _, cx| {
                    s.console_full = !s.console_full;
                    cx.notify();
                })),
            )
    }

    pub(crate) fn terminal_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let dark = self.settings.dark;
        let online = self.terminal_online();
        let running = self.terminal.periodic.is_some();
        let hex = self.settings.hex;
        let send = self.input("send", "", w, cx);
        let interval = self.input("send-ms", "1000", w, cx);
        if self.terminal.placeholder_hex != Some(hex) {
            self.terminal.placeholder_hex = Some(hex);
            send.update(cx, |input, cx| {
                input.set_placeholder(if hex { "01 02 FF" } else { "输入命令" }, w, cx)
            });
        }
        self.terminal.refresh();
        let display = if self.terminal.commands {
            self.shortcuts_view(cx)
        } else {
            self.terminal.stream(dark)
        };
        let footer = row()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .gap(px(4.))
            .child(
                tool("terminal-commands", "list", "快捷命令")
                    .compact()
                    .disabled(running)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.terminal.commands = !s.terminal.commands;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&send).small().disabled(running)),
            )
            .child(
                btn("send-format", if hex { "HEX" } else { "文本" }, hex)
                    .compact()
                    .disabled(running)
                    .tooltip("切换文本或 HEX 发送")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.settings.hex = !s.settings.hex;
                        s.settings.ending = if s.settings.hex { "无" } else { "LF" }.into();
                        s.dirty();
                        cx.notify();
                    })),
            )
            .child(
                btn("send-ending", self.settings.ending.clone(), self.open_menu == Some(DropdownMenu::TermEnding))
                    .compact()
                    .child(icon("chevron-down").size(px(11.)))
                    .disabled(running)
                    .tooltip("选择行尾 · 无 / LF / CR / CRLF")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.open_menu = if s.open_menu == Some(DropdownMenu::TermEnding) { None } else { Some(DropdownMenu::TermEnding) };
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .w(px(68.))
                    .flex_shrink_0()
                    .child(Input::new(&interval).small().disabled(running)),
            )
            .child(div().text_size(px(12.)).text_color(muted(dark)).child("ms"))
            .child(
                btn("send-timer", "定时", running)
                    .compact()
                    .disabled(!online && !running)
                    .tooltip("启动或停止定时发送 · 50–60000 ms")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.toggle_timer(cx);
                        cx.notify();
                    })),
            )
            .child(
                btn("send-now", if running { "停止" } else { "发送" }, true)
                    .disabled(!online && !running)
                    .on_click(cx.listener(|s, _, _, cx| {
                        if s.terminal.periodic.take().is_none() {
                            s.send_text(cx);
                        }
                        cx.notify();
                    })),
            );
        col()
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .p(px(9.))
            .gap(px(5.))
            .child(self.terminal_header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .rounded(px(9.))
                    .px(px(9.))
                    .py(px(4.))
                    .overflow_hidden()
                    .bg(if dark { rgb(0x172233) } else { rgb(0xf4f7fb) })
                    .child(display),
            )
            .child(footer)
            .when(self.open_menu == Some(DropdownMenu::TermEnding) && !running, |c| {
                let mut menu = col().gap(px(2.)).p(px(5.)).rounded_xl()
                    .border_1().border_color(rim_color(dark)).bg(glass_float(dark, self.settings.opacity)).shadow_lg().w(px(72.));
                for (idx, end) in ENDINGS.into_iter().enumerate() {
                    menu = menu.child(btn(("opt-end", idx), end, self.settings.ending == end).small().on_click(cx.listener(move |s, _, _, cx| {
                        s.settings.ending = end.into();
                        s.open_menu = None;
                        s.dirty();
                        cx.notify();
                    })));
                }
                c.child(div().absolute().bottom(px(46.)).right(px(175.)).child(menu))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{LIMIT, LOG, Terminal, encode};

    #[test]
    fn payloads_preserve_byte_boundaries_and_line_endings() {
        assert_eq!(
            encode("00ff 81", true, "CRLF").unwrap(),
            [0, 255, 129, 13, 10]
        );
        assert_eq!(
            encode(" 测试 ", false, "LF").unwrap(),
            " 测试 \n".as_bytes()
        );
        for bad in ["A B", "GG", "0x10", "  ", "中"] {
            assert!(encode(bad, true, "无").is_err());
        }
    }

    #[test]
    fn terminal_freeze_and_clear_keep_log_separate() {
        let mut t = Terminal::default();
        t.push("LOG", b"open");
        t.push("RX", &[0, 255]);
        t.push("TX", b"abc");
        t.mode = 1;
        t.filter = 1;
        t.time = false;
        t.refresh();
        t.toggle_pause();
        for _ in 0..LIMIT + 3 {
            t.push("RX", b"x");
        }
        t.refresh();
        assert_eq!(t.copy_text(), "RX  00 FF");
        t.toggle_pause();
        t.refresh();
        assert_eq!(t.visible.len(), LIMIT);
        t.clear_visible();
        t.refresh();
        assert!(t.visible.is_empty());
        t.mode = LOG;
        t.dirty = true;
        t.refresh();
        assert_eq!(t.copy_text(), "LOG  open");
    }
}
