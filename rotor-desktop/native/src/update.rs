//! Native device maintenance. The UI only owns snapshots. The worker owns the
//! exclusive serial port or a bounded HTTP transaction until terminal status.
pub(crate) mod c5;
mod g431;

use crate::{ConfirmAction, ConfirmDialog, Rotor, accent, btn, col, ink, muted, rim_color, row, surface};
use gpui_kit::{
    component::{
        Disableable,
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

enum Outcome {
    Files(PathBuf, Vec<PathBuf>),
    Serial(g431::Image, String, u32, bool),
    Status(c5::Device, bool),
    Config(String, c5::Form),
    Saved(String),
}
enum Event {
    Progress(u8, String),
    Done(Result<Outcome, String>),
}
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum OtaStage {
    #[default]
    Idle,
    Verified,
    Installing,
    InstallSent,
    Reconnecting,
    AwaitingVerify,
    ManualCheckNeeded,
    Done,
    Timeout,
    Cancelled,
    Failed,
}
#[derive(Default)]
struct Status {
    message: String,
    percent: u8,
    failed: bool,
}

#[derive(Default)]
pub(crate) struct Update {
    events: Option<Receiver<Event>>,
    cancel: Option<Arc<AtomicBool>>,
    wireless: bool,
    motor: Status,
    radio: Status,
    pub(crate) stage: OtaStage,
    pre_motor_mode: bool,
    expected_version: Option<u32>,
    expected_port: Option<String>,
    expected_identity: Option<g431::PortIdentity>,
    baseline_info_seq: Option<u64>,
    verify_deadline: Option<Instant>,
    folder: Option<PathBuf>,
    files: Vec<PathBuf>,
    offset: usize,
    selected: Option<g431::Image>,
    device: Option<c5::Device>,
    image: Option<c5::Image>,
    verified: bool,
    config: Option<(String, c5::Form)>,
    fill_form: bool,
}

impl Update {
    pub(crate) fn busy(&self) -> bool {
        self.events.is_some()
    }
    fn status(&mut self, wireless: bool) -> &mut Status {
        if wireless {
            &mut self.radio
        } else {
            &mut self.motor
        }
    }
    fn clear_verify_expectation(&mut self) {
        self.expected_version = None;
        self.expected_port = None;
        self.expected_identity = None;
        self.baseline_info_seq = None;
        self.verify_deadline = None;
    }
    pub(crate) fn apply_serial_reconnect_outcome(
        &mut self,
        port: &str,
        found: bool,
        now: Instant,
    ) -> (bool, String) {
        let was_motor = self.pre_motor_mode;
        if !found {
            self.stage = OtaStage::ManualCheckNeeded;
            self.clear_verify_expectation();
            (
                false,
                format!("安装命令已发送，未按原设备身份重现串口 {port}，已停止自动接管，请手动核对"),
            )
        } else if !was_motor {
            self.stage = OtaStage::Reconnecting;
            self.clear_verify_expectation();
            (
                false,
                "已通过设备 CRC 并发送安装命令，正在以通用串口重连（静默）".into(),
            )
        } else {
            self.stage = OtaStage::AwaitingVerify;
            self.verify_deadline = Some(now + Duration::from_secs(5));
            (
                true,
                "已通过设备 CRC 并发送安装命令，正在重连并核对目标版本".into(),
            )
        }
    }
    pub(crate) fn on_serial_connected(&mut self, motor_mode: bool) -> Option<String> {
        if self.stage == OtaStage::Reconnecting && !motor_mode {
            self.stage = OtaStage::Done;
            self.clear_verify_expectation();
            return Some("已按通用串口重连完成（静默）".into());
        }
        None
    }
    pub(crate) fn on_serial_disconnected(&mut self) -> Option<String> {
        if matches!(self.stage, OtaStage::Reconnecting | OtaStage::AwaitingVerify) {
            self.stage = OtaStage::Failed;
            self.clear_verify_expectation();
            return Some("重连或核对期间串口断开，已停止自动接管".into());
        }
        None
    }
    pub(crate) fn evaluate_verify_timeout(&mut self, now: Instant) -> Option<String> {
        if self.stage != OtaStage::AwaitingVerify {
            return None;
        }
        let deadline = self.verify_deadline?;
        if now >= deadline {
            self.stage = OtaStage::Timeout;
            self.clear_verify_expectation();
            return Some("重连后 5 秒内未收到设备版本响应，已停止自动接管".into());
        }
        None
    }
    pub(crate) fn evaluate_verify_info(
        &mut self,
        info_seq: u64,
        reported_ver: Option<&str>,
    ) -> Option<Result<String, String>> {
        if self.stage != OtaStage::AwaitingVerify {
            return None;
        }
        if info_seq == 0 || Some(info_seq) == self.baseline_info_seq {
            return None;
        }
        let expected_ver = self.expected_version?;
        let ver = reported_ver?;
        let actual_ver = g431::parse_version(ver);
        self.clear_verify_expectation();
        if actual_ver == Some(expected_ver) {
            self.stage = OtaStage::Done;
            Some(Ok(format!("版本核对通过 (v{expected_ver})")))
        } else {
            self.stage = OtaStage::Failed;
            Some(Err(format!(
                "版本不匹配：期望 {expected_ver}，设备报告 {ver}，已停止自动接管"
            )))
        }
    }
    fn launch(
        &mut self,
        wireless: bool,
        title: &str,
        job: impl FnOnce(&mut dyn FnMut(u8, String)) -> anyhow::Result<Outcome> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.wireless = wireless;
        *self.status(wireless) = Status {
            message: title.into(),
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        self.events = Some(rx);
        thread::spawn(move || {
            let result = job(&mut |percent, s| {
                let _ = tx.send(Event::Progress(percent, s));
            });
            let _ = tx.send(Event::Done(result.map_err(|e| format!("{e:#}"))));
        });
    }
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn block(dark: bool) -> Div {
    col()
        .w_full()
        .flex_none()
        .gap_3()
        .p_4()
        .rounded(px(18.))
        .border_1()
        .border_color(rim_color(dark))
        .bg(surface(dark).opacity(if dark { 0.56 } else { 0.68 }))
        .shadow_sm()
        .text_color(ink(dark))
}
fn title(label: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}
fn note(dark: bool, text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(px(13.))
        .text_color(muted(dark))
        .truncate()
        .child(text.into())
}
fn metric(dark: bool, label: &'static str, value: String) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(note(dark, label))
        .child(
            div()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
}
fn feedback(dark: bool, status: &Status) -> Div {
    let mut view = col().gap_2().w_full();
    let color = if status.failed {
        rgb(0xde5555).into()
    } else {
        accent()
    };
    if status.percent != 0 {
        view = view.child(
            div()
                .h(px(5.))
                .w_full()
                .bg(muted(dark).opacity(0.17))
                .rounded_full()
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(color)
                        .w(relative(status.percent as f32 / 100.)),
                ),
        );
    }
    if !status.message.is_empty() {
        view = view.child(
            row()
                .gap_2()
                .justify_between()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(color)
                        .child(status.message.clone()),
                )
                .child(if status.percent == 0 {
                    String::new()
                } else {
                    format!("{}%", status.percent)
                }),
        );
    }
    view
}

impl Rotor {
    fn update_note(&mut self, wireless: bool, message: String, failed: bool) {
        *self.update.status(wireless) = Status {
            message: message.clone(),
            failed,
            ..Default::default()
        };
        self.log(message);
    }
    pub(crate) fn update_tick(&mut self, cx: &mut Context<Self>) {
        self.verify_ota_timeout(cx);
        while let Some(rx) = &self.update.events {
            let event = match rx.try_recv() {
                Ok(e) => e,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    Event::Done(Err("更新任务已中断，请检查设备状态".into()))
                }
            };
            let wireless = self.update.wireless;
            match event {
                Event::Progress(percent, message) => {
                    if !wireless {
                        if percent == 92 && self.update.stage == OtaStage::Installing {
                            self.update.stage = OtaStage::InstallSent;
                        } else if percent == 96
                            && matches!(self.update.stage, OtaStage::Installing | OtaStage::InstallSent)
                        {
                            self.update.stage = OtaStage::Reconnecting;
                        }
                    }
                    let status = self.update.status(wireless);
                    status.message = message;
                    status.percent = percent;
                }
                Event::Done(outcome) => {
                    self.update.events = None;
                    self.update.cancel = None;
                    let mut completed = false;
                    let failed = outcome.is_err();
                    let text = match outcome {
                        Err(msg) => {
                            self.update.stage = if msg.contains("取消") {
                                OtaStage::Cancelled
                            } else {
                                OtaStage::Failed
                            };
                            msg
                        }
                        Ok(Outcome::Files(folder, files)) => {
                            self.update.folder = Some(folder);
                            self.update.offset = 0;
                            self.update.files = files;
                            if let Some(path) = self.update.files.first().cloned() {
                                self.select_motor_image(path);
                            }
                            cx.notify();
                            if self.update.files.is_empty() {
                                "未找到 BIN、HEX 或 OTA 文件".into()
                            } else {
                                continue;
                            }
                        }
                        Ok(Outcome::Serial(image, port, baud, found)) => {
                            self.update.selected = Some(image);
                            completed = true;
                            let (reconnect_motor, msg) = self.update.apply_serial_reconnect_outcome(
                                &port,
                                found,
                                Instant::now(),
                            );
                            if found {
                                if reconnect_motor {
                                    self.reconnect_serial(port, baud);
                                } else {
                                    self.reconnect_generic_serial(port, baud);
                                }
                            }
                            msg
                        }
                        Ok(Outcome::Status(device, installed)) => {
                            completed = installed;
                            self.update.verified = installed;
                            self.update.stage = if installed { OtaStage::Done } else { OtaStage::Verified };
                            let msg = match (installed, device.elf.is_some()) {
                                (true, true) => "更新完成，已核对分区、版本和 ELF 哈希",
                                (true, false) => "已核对运行分区和版本，设备未提供 ELF 哈希",
                                _ => "已读取设备状态",
                            };
                            self.update.device = Some(device);
                            msg.into()
                        }
                        Ok(Outcome::Config(origin, config)) => {
                            self.update.config = Some((origin, config));
                            self.update.fill_form = true;
                            "已读取通信配置".into()
                        }
                        Ok(Outcome::Saved(message)) => message,
                    };
                    self.update_note(wireless, text, failed);
                    if completed {
                        self.update.status(wireless).percent = 100
                    }
                }
            }
            cx.notify();
        }
    }

    fn select_motor_image(&mut self, path: PathBuf) {
        if self.update.busy() {
            return;
        }
        self.update.selected = None;
        match g431::inspect(&path, 1) {
            Ok((info, _)) => {
                self.update.selected = Some(info);
                self.update.motor = Status::default();
            }
            Err(e) => self.update_note(false, format!("{} · {e:#}", name(&path)), true),
        }
    }
    pub(crate) fn pick_motor_image(&mut self, cx: &mut Context<Self>) {
        if self.update.busy() || self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择电机应用固件 (.bin/.hex/.ota)".into()),
        });
        cx.spawn(async move |weak, cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
            let _ = weak.update(cx, |this, cx| {
                this.dialog_open = false;
                if let Some(path) = picked {
                    this.select_motor_image(path);
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn scan_images(&mut self, choose: bool, cx: &mut Context<Self>) {
        if self.update.busy() {
            return;
        }
        if choose {
            if self.dialog_open {
                return;
            }
            self.dialog_open = true;
            let rx = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("选择固件目录".into()),
            });
            cx.spawn(async move |weak, cx| {
                let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
                let _ = weak.update(cx, |this, cx| {
                    this.dialog_open = false;
                    if let Some(folder) = picked {
                        this.start_scan_folder(folder);
                    }
                    cx.notify();
                });
            })
            .detach();
        } else if let Some(folder) = self.update.folder.clone() {
            self.start_scan_folder(folder);
        }
    }
    fn start_scan_folder(&mut self, folder: PathBuf) {
        self.update.selected = None;
        self.update.files.clear();
        self.update.launch(false, "正在扫描固件目录", move |_| {
            let files = g431::scan(&folder)?;
            Ok(Outcome::Files(folder, files))
        });
    }

    fn prepare_motor(&mut self, install: bool) {
        if self.update.busy() {
            return;
        }
        let Some(info) = self.update.selected.clone() else {
            return;
        };
        let output = g431::sidecar(&info.path);
        if info.package.is_none() && output.exists() {
            self.confirm_dialog = Some(ConfirmDialog {
                title: "替换同名 OTA 包？".into(),
                body: format!("已有 OTA 包与当前源文件不匹配。\n{}", output.display()),
                action: ConfirmAction::PrepareMotor { install },
            });
            return;
        }
        if install {
            let Some((port, baud)) = self.serial_endpoint() else {
                return;
            };
            self.confirm_dialog = Some(ConfirmDialog {
                title: "更新并重启电机控制器？".into(),
                body: format!(
                    "{port}  ·  {baud} baud\n{}\n版本 {}  ·  {} 字节  ·  CRC32 {:08X}\n请确认设备型号与固件匹配，更新期间请勿断电。",
                    info.path.display(),
                    info.version,
                    info.size,
                    info.crc
                ),
                action: ConfirmAction::PrepareMotor { install: true },
            });
            return;
        }
        self.prepare_motor_confirmed(false);
    }
    pub(crate) fn verify_ota_timeout(&mut self, cx: &mut Context<Self>) {
        if let Some(msg) = self.update.evaluate_verify_timeout(Instant::now()) {
            self.enable_motor(false, cx);
            self.update_note(false, msg, true);
        }
    }
    pub(crate) fn verify_ota_identity(&mut self, cx: &mut Context<Self>) {
        let ver = self
            .motor
            .info
            .get("VER")
            .or_else(|| self.motor.info.get("FW"))
            .cloned();
        match self
            .update
            .evaluate_verify_info(self.motor.info_seq, ver.as_deref())
        {
            Some(Ok(msg)) => self.update_note(false, msg, false),
            Some(Err(msg)) => {
                self.enable_motor(false, cx);
                self.update_note(false, msg, true);
            }
            None => {}
        }
    }
    pub(crate) fn cancel_motor_update(&mut self) {
        if let Some(cancel) = &self.update.cancel {
            cancel.store(true, Ordering::Release);
            self.update.stage = OtaStage::Cancelled;
        }
    }
    pub(crate) fn prepare_motor_confirmed(&mut self, install: bool) {
        if self.update.busy() {
            return;
        }
        let Some(info) = self.update.selected.clone() else {
            return;
        };
        let endpoint = if install {
            let Some((port, baud)) = self.serial_endpoint() else {
                return;
            };
            Some((port, baud))
        } else {
            None
        };
        let (image, data) = match g431::prepare(&info) {
            Ok(pack) => pack,
            Err(e) => {
                self.update.selected = None;
                self.update.stage = OtaStage::Failed;
                self.update_note(false, format!("{e:#}"), true);
                return;
            }
        };
        self.update.selected = Some(image.clone());
        self.update.stage = OtaStage::Verified;
        let Some((port, baud)) = endpoint else {
            self.update_note(false, "OTA 包已生成并通过 CRC32 校验".into(), false);
            return;
        };
        if self.serial_endpoint() != Some((port.clone(), baud)) {
            self.update.stage = OtaStage::Failed;
            self.update_note(false, "串口已变化，请重新连接".into(), true);
            return;
        }
        let expected_identity = g431::capture_port_identity(&port);
        self.update.pre_motor_mode = self.motor_mode;
        self.update.expected_version = Some(image.version);
        self.update.expected_port = Some(port.clone());
        self.update.expected_identity = expected_identity.clone();
        self.update.baseline_info_seq = Some(self.motor.info_seq);
        self.update.verify_deadline = None;
        self.update.stage = OtaStage::Installing;
        self.disconnect();
        let cancel = Arc::new(AtomicBool::new(false));
        self.update.cancel = Some(cancel.clone());
        self.update.launch(
            false,
            "已校验固件，正在独占串口",
            move |progress| {
                let mut serial = serialport::new(&port, baud)
                    .timeout(Duration::from_millis(200))
                    .open()?;
                serial.clear(serialport::ClearBuffer::Input)?;
                g431::install(&mut *serial, &data, image.version, &cancel, &mut *progress)?;
                drop(serial);
                progress(92, "安装命令已发送，等待设备重启…".into());
                thread::sleep(Duration::from_millis(1200));
                progress(96, "正在按设备身份重连原串口…".into());
                for _ in 0..11 {
                    let ports = serialport::available_ports().unwrap_or_default();
                    if g431::port_matches_identity(&ports, &port, expected_identity.as_ref()) {
                        return Ok(Outcome::Serial(image, port, baud, true));
                    }
                    thread::sleep(Duration::from_millis(800));
                }
                Ok(Outcome::Serial(image, port, baud, false))
            },
        );
    }

    pub(crate) fn firmware_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.settings.dark;
        let busy = self.update.busy();
        let image = self.update.selected.as_ref();
        let endpoint = self.serial_endpoint();
        let port = endpoint
            .as_ref()
            .map(|(p, b)| format!("{p}   ·   {b} baud"))
            .unwrap_or_else(|| "请先从连接栏连接物理串口".into());
        let folder = self
            .update
            .folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "未选择固件目录".into());
        let mut info =
            block(dark).child(
                row()
                    .gap_2()
                    .child(title("电机固件"))
                    .child(note(dark, "STM32G431").flex_1())
                    .child(btn("g431-scan", "选择目录", false).disabled(busy).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.scan_images(true, cx);
                            cx.notify()
                        }),
                    ))
                    .child(
                        btn("g431-choose", "选择文件", image.is_none())
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pick_motor_image(cx);
                                cx.notify()
                            })),
                    ),
            );
        if let Some(item) = image {
            let pkg = item
                .package
                .as_ref()
                .map(|p| format!("已校验 OTA 包   ·   {}", p.display()))
                .unwrap_or_else(|| {
                    if g431::sidecar(&item.path).exists() {
                        "同名 OTA 包与源文件不匹配".into()
                    } else {
                        "尚未生成 OTA 包，开始更新时将自动打包".into()
                    }
                });
            info = info
                .child(title(name(&item.path)).truncate())
                .child(note(dark, item.path.display().to_string()))
                .child(
                    row()
                        .gap_3()
                        .child(metric(dark, "版本", item.version.to_string()))
                        .child(metric(
                            dark,
                            "应用大小",
                            format!("{:.1} KiB", item.size as f64 / 1024.),
                        ))
                        .child(metric(dark, "CRC32", format!("{:08X}", item.crc))),
                )
                .child(note(dark, pkg));
        } else {
            info = info.child(note(
                dark,
                "请选择应用 BIN、Intel HEX 或 OTA 包，应用大小上限为 112 KiB。",
            ));
        }
        let mut actions = row().gap_2().child(note(dark, port).flex_1());
        if let Some(cancel) = self.update.cancel.clone() {
            actions = actions.child(
                btn("g431-cancel", "停止更新", false)
                    .disabled(self.update.motor.percent >= 98 || cancel.load(Ordering::Acquire))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_dialog = Some(ConfirmDialog {
                            title: "停止更新？".into(),
                            body: "停止后可能需要重新启动控制器并完整更新。".into(),
                            action: ConfirmAction::CancelMotor,
                        });
                        cx.notify()
                    })),
            );
        } else {
            actions = actions
                .child(
                    btn("g431-package", "生成 OTA 包", false)
                        .disabled(busy || image.is_none_or(|i| i.package.is_some()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.prepare_motor(false);
                            cx.notify()
                        })),
                )
                .child(
                    btn("g431-start", "开始更新", true)
                        .disabled(busy || image.is_none() || endpoint.is_none())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.prepare_motor(true);
                            cx.notify()
                        })),
                );
        }
        let mut steps = row().gap_2();
        for (i, (threshold, label)) in [
            (1, "固件校验"),
            (2, "擦除"),
            (5, "传输"),
            (92, "设备 CRC"),
            (98, "安装"),
        ]
        .into_iter()
        .enumerate()
        {
            let color = if self.update.motor.percent >= threshold {
                accent()
            } else {
                muted(dark)
            };
            steps = steps.child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(color)
                    .child(format!("0{}   {label}", i + 1)),
            );
        }
        let progress = block(dark)
            .child(steps)
            .child(feedback(dark, &self.update.motor))
            .child(actions);
        let mut files = block(dark).child(
            row().gap_2().child(note(dark, folder).flex_1()).child(
                btn("g431-refresh", "重新扫描", false)
                    .disabled(busy || self.update.folder.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.scan_images(false, cx);
                        cx.notify()
                    })),
            ),
        );
        let count = self.update.files.len();
        let start = self.update.offset;
        let limit = 8;
        if count > limit {
            files = files.child(
                row()
                    .gap_2()
                    .child(
                        note(
                            dark,
                            format!(
                                "{} – {}  /  {count} 个文件",
                                start + 1,
                                (start + limit).min(count)
                            ),
                        )
                        .flex_1(),
                    )
                    .child(
                        btn("prev-fw", "上一页", false)
                            .disabled(busy || start == 0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update.offset = start.saturating_sub(limit);
                                cx.notify()
                            })),
                    )
                    .child(
                        btn("next-fw", "下一页", false)
                            .disabled(busy || start + limit >= count)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update.offset = start + limit;
                                cx.notify()
                            })),
                    ),
            );
        }
        for (index, path) in self.update.files.iter().enumerate().skip(start).take(limit) {
            let current = image.is_some_and(|i| i.path == *path);
            let label = path
                .strip_prefix(self.update.folder.as_deref().unwrap_or(Path::new("")))
                .unwrap_or(path)
                .display()
                .to_string();
            let path = path.clone();
            files = files.child(
                row().gap_2().child(note(dark, label).flex_1()).child(
                    btn(
                        ("image", index),
                        if current { "已选择" } else { "选择" },
                        false,
                    )
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_motor_image(path.clone());
                        cx.notify()
                    })),
                ),
            );
        }
        col()
            .id("firmware-page")
            .flex_1()
            .w_full()
            .min_h_0()
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .child(info)
            .child(progress)
            .child(files)
            .into_any_element()
    }

    fn radio_origin(&self, cx: &App) -> anyhow::Result<String> {
        c5::address(&self.value("radio-ip", cx))
    }
    fn read_radio(&mut self, config: bool, cx: &App) {
        if self.update.busy() {
            return;
        }
        let origin = match self.radio_origin(cx) {
            Ok(s) => s,
            Err(e) => {
                self.update_note(true, e.to_string(), true);
                return;
            }
        };
        self.update.config = None;
        self.update.device = None;
        self.update.verified = false;
        if config {
            self.update.launch(true, "正在读取通信配置", move |_| {
                let settings = c5::config(&origin)?;
                Ok(Outcome::Config(origin, settings))
            });
        } else {
            self.update.launch(true, "正在读取设备状态", move |_| {
                Ok(Outcome::Status(c5::status(&origin)?, false))
            });
        }
    }
    fn pick_radio(&mut self, cx: &mut Context<Self>) {
        if self.update.busy() || self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择无线调试器应用固件 (.bin)".into()),
        });
        cx.spawn(async move |weak, cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
            let _ = weak.update(cx, |this, cx| {
                this.dialog_open = false;
                if let Some(path) = picked {
                    this.update.image = None;
                    this.update.verified = false;
                    match c5::inspect(&path) {
                        Ok((image, _)) => {
                            this.update.image = Some(image);
                            this.update.radio = Status::default();
                        }
                        Err(e) => this.update_note(true, format!("{e:#}"), true),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn install_radio(&mut self, cx: &App) {
        if self.update.busy() || self.update.verified {
            return;
        }
        let (Some(device), Some(image)) = (self.update.device.clone(), self.update.image.clone())
        else {
            return;
        };
        if self.radio_origin(cx).ok().as_ref() != Some(&device.origin)
            || device.ready(Some(&image)).is_err()
        {
            return;
        }
        self.confirm_dialog = Some(ConfirmDialog {
            title: "更新并重启无线调试器？".into(),
            body: format!(
                "{}   ·   {} → {}\n{}\n版本 {} → {}\n请在重启完成前保持供电。",
                device.origin,
                device.run,
                device.next,
                image.path.display(),
                device.version,
                image.version
            ),
            action: ConfirmAction::InstallRadio,
        });
    }
    pub(crate) fn install_radio_confirmed(&mut self, cx: &App) {
        if self.update.busy() || self.update.verified {
            return;
        }
        let (Some(device), Some(image)) = (self.update.device.clone(), self.update.image.clone())
        else {
            return;
        };
        if self.radio_origin(cx).ok().as_ref() != Some(&device.origin)
            || device.ready(Some(&image)).is_err()
        {
            return;
        }
        self.update.device = None;
        self.update
            .launch(true, "正在复核设备与固件", move |progress| {
                Ok(Outcome::Status(
                    c5::install(&device, &image, progress)?,
                    true,
                ))
            });
    }
    fn apply_radio(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.update.busy() {
            return;
        }
        let Some((origin, prior)) = self.update.config.clone() else {
            return;
        };
        if self.radio_origin(cx).ok().as_ref() != Some(&origin) {
            return;
        }
        let values: c5::Form = prior
            .keys()
            .map(|&key| (key, self.value(&format!("cfg-{key}"), cx)))
            .collect();
        if let Err(e) = c5::validate(&values) {
            self.update_note(true, e.to_string(), true);
            return;
        }
        if values == prior {
            self.update_note(true, "配置未变化".into(), false);
            return;
        }
        let warn = if !values["pass"].is_empty() && origin.starts_with("http://") {
            "\n当前使用 HTTP，密码将以明文传输。"
        } else {
            ""
        };
        self.confirm_dialog = Some(ConfirmDialog {
            title: "应用并保存通信配置？".into(),
            body: format!("{origin}\n网络设置将立即生效，可能需要重新连接。{warn}"),
            action: ConfirmAction::ApplyRadio,
        });
    }
    pub(crate) fn apply_radio_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update.busy() {
            return;
        }
        let Some((origin, prior)) = self.update.config.clone() else {
            return;
        };
        if self.radio_origin(cx).ok().as_ref() != Some(&origin) {
            return;
        }
        let values: c5::Form = prior
            .keys()
            .map(|&key| (key, self.value(&format!("cfg-{key}"), cx)))
            .collect();
        if let Err(e) = c5::validate(&values) {
            self.update_note(true, e.to_string(), true);
            return;
        }
        self.set_value("cfg-pass", "", window, cx);
        self.update.config = None;
        self.update.device = None;
        self.update.launch(true, "正在复核并提交配置", move |_| {
            Ok(Outcome::Saved(c5::apply(&origin, &prior, &values)?))
        });
    }

    fn c5_field_options(key: &str) -> Option<&'static [(&'static str, &'static str)]> {
        match key {
            "mode" => Some(&[("RAW", "RAW"), ("A55A", "A55A"), ("AUTO", "AUTO")]),
            "uartChannel" => Some(&[("0", "通道 1"), ("1", "通道 0"), ("2", "双通道")]),
            "wifiMode" => Some(&[
                ("0", "AP"),
                ("1", "STA"),
                ("2", "双模"),
                ("3", "关闭"),
            ]),
            "band" => Some(&[("2.4G", "2.4G"), ("5G", "5G")]),
            "canFd" => Some(&[("0", "关"), ("1", "开")]),
            "canBrs" => Some(&[("0", "关"), ("1", "开")]),
            "canFilter" => Some(&[("0", "全收"), ("1", "范围滤波")]),
            "canFilterExt" => Some(&[("0", "标准帧 11b"), ("1", "扩展帧 29b")]),
            _ => None,
        }
    }

    fn config_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let dark = self.settings.dark;
        let Some((_, form)) = self.update.config.clone() else {
            return block(dark);
        };
        let mut panel = block(dark).child(
            row()
                .gap_2()
                .child(title("通信配置").flex_1())
                .child(btn("cfg-reload", "重新读取", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.read_radio(true, cx);
                        cx.notify()
                    },
                )))
                .child(btn("cfg-back", "返回更新", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.inputs.remove("cfg-pass");
                        this.update.config = None;
                        this.update.radio = Status::default();
                        cx.notify()
                    },
                ))),
        );
        for group in c5::FIELDS.chunks(3) {
            let mut line = row().gap_3();
            for &(key, label, _) in group {
                let Some(value) = form.get(key) else { continue };
                let id = format!("cfg-{key}");
                if self.update.fill_form {
                    self.inputs.remove(&id);
                }
                let state = if key == "pass" {
                    self.inputs
                        .entry(id.clone())
                        .or_insert_with(|| cx.new(|cx| InputState::new(window, cx).masked(true)))
                        .clone()
                } else {
                    self.input(&id, value, window, cx)
                };
                if let Some(opts) = Self::c5_field_options(key) {
                    let cur = self.value(&id, cx);
                    let mut pills = row().gap(px(4.));
                    for (oi, &(ov, ol)) in opts.iter().enumerate() {
                        pills = pills.child(
                            btn(format!("cfg-{key}-{oi}"), ol, cur == ov)
                                .small()
                                .flex_1()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_value(&format!("cfg-{key}"), ov, window, cx);
                                    cx.notify();
                                })),
                        );
                    }
                    line = line.child(
                        col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(note(dark, label))
                            .child(pills),
                    );
                } else {
                    line = line.child(
                        col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(note(dark, label))
                            .child(Input::new(&state)),
                    );
                }
            }
            panel = panel.child(line);
        }
        self.update.fill_form = false;
        panel.child(
            row()
                .gap_2()
                .child(note(dark, "更改网络参数可能导致连接中断。").flex_1())
                .child(btn("cfg-save", "应用并保存", true).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.apply_radio(window, cx);
                        cx.notify()
                    },
                ))),
        )
    }

    pub(crate) fn device_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dark = self.settings.dark;
        let busy = self.update.busy();
        let subscribe = !self.inputs.contains_key("radio-ip");
        let address = self.input("radio-ip", "192.168.4.1", window, cx);
        if subscribe {
            cx.subscribe_in(&address, window, |this, _, event: &InputEvent, _, cx| {
                if this.update.busy() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        this.update.device = None;
                        this.update.config = None;
                        this.inputs.remove("cfg-pass");
                        this.update.radio = Status::default();
                    }
                    InputEvent::PressEnter { .. } => this.read_radio(false, cx),
                    _ => return,
                }
                cx.notify()
            })
            .detach();
        }
        let header = block(dark).child(
            row()
                .gap_3()
                .child(title("无线调试器"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&address).disabled(busy)),
                )
                .child(
                    btn("device-read", "读取设备", false)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.read_radio(false, cx);
                            cx.notify()
                        })),
                )
                .child(
                    btn("device-config", "通信配置", false)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.read_radio(true, cx);
                            cx.notify()
                        })),
                ),
        );
        let mut page = col()
            .id("device-maintenance")
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3()
            .p_3()
            .child(header);
        if self.update.config.is_some() {
            page = page
                .child(self.config_panel(window, cx))
                .child(feedback(dark, &self.update.radio));
            return page.into_any_element();
        }
        let device = self.update.device.as_ref();
        let image = self.update.image.as_ref();
        let mut current = block(dark).child(title("设备状态"));
        if let Some(d) = device {
            current = current.child(
                row()
                    .gap_3()
                    .child(metric(dark, "设备型号", "ESP32-C5".into()))
                    .child(metric(dark, "当前版本", d.version.clone()))
                    .child(metric(dark, "运行分区", d.run.clone()))
                    .child(metric(dark, "目标分区", d.next.clone()))
                    .child(metric(
                        dark,
                        "分区容量",
                        format!("{:.2} MiB", d.capacity as f64 / 1048576.),
                    )),
            );
            current = current.child(note(dark, "项目   Wireless_Serial_Esp32c5   ·   协议   HTTP OTA / Config"));
            if let Some(elf) = &d.elf {
                current = current.child(note(dark, format!("ELF   {elf}")));
            }
        } else {
            current = current.child(note(
                dark,
                "请将电脑与无线模块接入同一网络，输入模块 IP 后读取设备。",
            ));
        }
        let mut firmware = block(dark).child(
            row()
                .gap_2()
                .child(
                    title(
                        image
                            .map(|i| name(&i.path))
                            .unwrap_or_else(|| "应用固件".into()),
                    )
                    .flex_1()
                    .min_w_0()
                    .truncate(),
                )
                .child(
                    btn(
                        "c5-choose",
                        if image.is_some() {
                            "重新选择"
                        } else {
                            "选择固件"
                        },
                        false,
                    )
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pick_radio(cx);
                        cx.notify()
                    })),
                ),
        );
        if let Some(img) = image {
            firmware = firmware
                .child(note(dark, img.path.display().to_string()))
                .child(
                    row()
                        .gap_3()
                        .child(metric(dark, "目标版本", img.version.clone()))
                        .child(metric(
                            dark,
                            "固件大小",
                            format!("{:.2} MiB", img.size as f64 / 1048576.),
                        ))
                        .child(metric(
                            dark,
                            "SHA-256",
                            if img.appended {
                                "已核对附加摘要"
                            } else {
                                "固件未附加摘要"
                            }
                            .into(),
                        )),
                )
                .child(note(dark, format!("ELF   {}", img.elf)))
                .child(note(dark, format!("SHA-256   {}", img.digest)));
        } else {
            firmware = firmware.child(note(dark, "选择适配当前无线调试器的应用固件 (.bin)"));
        }
        let problem = device.and_then(|d| d.ready(image).err());
        let enabled = !busy
            && !self.update.verified
            && image.is_some()
            && device.is_some()
            && problem.is_none();
        let mut actions = block(dark).child(feedback(dark, &self.update.radio));
        if let Some(e) = problem {
            actions = actions.child(div().text_color(rgb(0xde5555)).child(e.to_string()));
        }
        actions = actions.child(
            row()
                .gap_2()
                .child(note(dark, "更新前将复核文件和设备，重启后自动核对运行分区。").flex_1())
                .child(
                    btn("c5-install", "远程更新", true)
                        .disabled(!enabled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.install_radio(cx);
                            cx.notify()
                        })),
                ),
        );
        page.child(current)
            .child(firmware)
            .child(actions)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn awaiting_state(expected_ver: u32, baseline_seq: u64, now: Instant) -> Update {
        let mut update = Update::default();
        update.pre_motor_mode = true;
        update.expected_version = Some(expected_ver);
        update.baseline_info_seq = Some(baseline_seq);
        let (reconnect_motor, _) = update.apply_serial_reconnect_outcome("COM9", true, now);
        assert!(reconnect_motor);
        assert_eq!(update.stage, OtaStage::AwaitingVerify);
        update
    }

    #[core::prelude::v1::test]
    fn ota_verify_matching_fresh_info_succeeds() {
        let now = Instant::now();
        let mut u = awaiting_state(12, 3, now);
        let res = u.evaluate_verify_info(4, Some("12"));
        assert!(matches!(res, Some(Ok(_))));
        assert_eq!(u.stage, OtaStage::Done);
        assert!(u.expected_version.is_none());
    }

    #[core::prelude::v1::test]
    fn ota_verify_mismatched_version_fails() {
        let now = Instant::now();
        let mut u = awaiting_state(12, 3, now);
        let res = u.evaluate_verify_info(4, Some("11"));
        assert!(matches!(res, Some(Err(_))));
        assert_eq!(u.stage, OtaStage::Failed);
        assert!(u.expected_version.is_none());
    }

    #[core::prelude::v1::test]
    fn ota_verify_semver_string_does_not_parse_as_123() {
        let now = Instant::now();
        let mut u = awaiting_state(123, 1, now);
        let res = u.evaluate_verify_info(2, Some("1.2.3"));
        assert!(matches!(res, Some(Err(_))));
        assert_eq!(u.stage, OtaStage::Failed);
    }

    #[core::prelude::v1::test]
    fn ota_verify_ignores_stale_or_zero_info_seq() {
        let now = Instant::now();
        let mut u = awaiting_state(12, 5, now);
        assert!(u.evaluate_verify_info(0, Some("12")).is_none());
        assert_eq!(u.stage, OtaStage::AwaitingVerify);
        assert!(u.evaluate_verify_info(5, Some("12")).is_none());
        assert_eq!(u.stage, OtaStage::AwaitingVerify);
    }

    #[core::prelude::v1::test]
    fn ota_verify_times_out_after_5s() {
        let now = Instant::now();
        let mut u = awaiting_state(12, 1, now);
        assert!(u.evaluate_verify_timeout(now + Duration::from_secs(4)).is_none());
        assert_eq!(u.stage, OtaStage::AwaitingVerify);
        assert!(u.evaluate_verify_timeout(now + Duration::from_secs(5)).is_some());
        assert_eq!(u.stage, OtaStage::Timeout);
        assert!(u.expected_version.is_none());
    }

    #[core::prelude::v1::test]
    fn ota_reconnect_missing_or_mismatched_port_needs_manual_check() {
        let mut u = Update::default();
        u.pre_motor_mode = true;
        u.expected_version = Some(12);
        let (reconnect_motor, _) = u.apply_serial_reconnect_outcome("COM9", false, Instant::now());
        assert!(!reconnect_motor);
        assert_eq!(u.stage, OtaStage::ManualCheckNeeded);
        assert!(u.expected_version.is_none());
    }

    #[core::prelude::v1::test]
    fn ota_reconnect_generic_serial_transitions_reconnecting_then_done_or_failed() {
        let mut u = Update::default();
        u.pre_motor_mode = false;
        u.expected_version = Some(12);
        let (reconnect_motor, _) = u.apply_serial_reconnect_outcome("COM9", true, Instant::now());
        assert!(!reconnect_motor);
        assert_eq!(u.stage, OtaStage::Reconnecting);
        assert!(u.on_serial_connected(false).is_some());
        assert_eq!(u.stage, OtaStage::Done);
        assert!(u.expected_version.is_none());

        let mut u2 = Update::default();
        u2.pre_motor_mode = false;
        let _ = u2.apply_serial_reconnect_outcome("COM9", true, Instant::now());
        assert_eq!(u2.stage, OtaStage::Reconnecting);
        assert!(u2.on_serial_disconnected().is_some());
        assert_eq!(u2.stage, OtaStage::Failed);

        let mut u3 = Update::default();
        u3.stage = OtaStage::InstallSent;
        assert_eq!(u3.stage, OtaStage::InstallSent);
    }
}
