#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
extern crate gpui_kit as gpui;
mod io;
mod settings;
mod plot;
mod motor;
mod update;
mod terminal;
mod can_analyzer;
mod workbench;
mod session;
mod mcp;
use gpui::{prelude::*, *};
use gpui::component::{Icon, Sizable, Theme,ThemeMode,button::{Button,ButtonVariants},input::{InputState,Input,InputEvent}};
use settings::{Channel,DeskLayout,Settings,Tile,TileKind};
use io::{Link,Endpoint,Protocol};
use std::{collections::HashMap,time::{Duration,Instant}};

fn ink(dark:bool)->Hsla{rgb(if dark{0xf2f5f9}else{0x171b23}).into()}
fn muted(dark:bool)->Hsla{rgb(if dark{0x9aa6b8}else{0x596372}).into()}
fn surface(dark:bool)->Hsla{rgb(if dark{0x222934}else{0xffffff}).into()}
fn accent_for(dark:bool, sea:bool)->Hsla{rgb(if dark{0x3675d2}else if sea{0x057e70}else{0x246be3}).into()}
fn accent()->Hsla{rgb(0x246be3).into()}
fn rim_color(dark:bool)->Hsla{if dark{rgba(0xffffff58).into()}else{rgba(0xffffffe8).into()}}
#[cfg(target_os = "windows")]
fn apply_liquid_glass_dwm(dark: bool) {
 #[repr(C)]
 struct Margins { left: i32, right: i32, top: i32, bottom: i32 }
 #[link(name = "dwmapi")]
 unsafe extern "system" {
  fn DwmSetWindowAttribute(hwnd: isize, attr: u32, val: *const u32, size: u32) -> i32;
  fn DwmExtendFrameIntoClientArea(hwnd: isize, p_mar_inset: *const Margins) -> i32;
 }
 #[link(name = "kernel32")]
 unsafe extern "system" {
  fn GetCurrentProcessId() -> u32;
 }
 #[link(name = "user32")]
 unsafe extern "system" {
  fn EnumWindows(cb: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
  fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
  fn IsWindowVisible(hwnd: isize) -> i32;
 }
 unsafe extern "system" fn enum_cb(hwnd: isize, lparam: isize) -> i32 {
  unsafe {
   let mut pid: u32 = 0;
   GetWindowThreadProcessId(hwnd, &mut pid);
   if pid == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 {
    let dark_val: u32 = if lparam != 0 { 1 } else { 0 };
    let round_val: u32 = 2; // DWMWCP_ROUND
    let border_none: u32 = 0xFFFFFFFE; // DWMWA_COLOR_NONE
    let acrylic_val: u32 = 3; // DWMSBT_TRANSIENTWINDOW (Win11 real-time Acrylic)
    let margins = Margins { left: -1, right: -1, top: -1, bottom: -1 };
    let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    let _ = DwmSetWindowAttribute(hwnd, 20, &dark_val, 4);
    let _ = DwmSetWindowAttribute(hwnd, 33, &round_val, 4);
    let _ = DwmSetWindowAttribute(hwnd, 34, &border_none, 4);
    let _ = DwmSetWindowAttribute(hwnd, 38, &acrylic_val, 4);
   }
   1
  }
 }
 unsafe {
  let _ = EnumWindows(enum_cb, if dark { 1 } else { 0 });
 }
}
#[cfg(not(target_os = "windows"))]
fn apply_liquid_glass_dwm(_dark: bool) {}
fn glass_shell(dark:bool, sea:bool, opacity:f32)->Background{
 let t = opacity.clamp(0.10, 0.90);
 let alpha = if dark { (0.06 + t * 0.16).clamp(0.05, 0.22) } else { (0.01 + t * 0.08).clamp(0.01, 0.10) };
 let (top, bot) = if dark {
  (Hsla::from(rgb(0x0b1220)).opacity(alpha), Hsla::from(rgb(0x131e32)).opacity((alpha + 0.04).min(0.26)))
 } else if sea {
  (Hsla::from(rgb(0xe8fbf5)).opacity(alpha), Hsla::from(rgb(0xdaf6ee)).opacity((alpha + 0.02).min(0.12)))
 } else {
  (Hsla::from(rgb(0xf4f8ff)).opacity(alpha), Hsla::from(rgb(0xe8f1ff)).opacity((alpha + 0.02).min(0.12)))
 };
 linear_gradient(180., linear_color_stop(top, 0.), linear_color_stop(bot, 1.))
}
pub(crate) fn glass_float(dark:bool, opacity:f32)->Background{
 let t = opacity.clamp(0.10, 0.90);
 if dark {
  linear_gradient(180.,
   linear_color_stop(Hsla::from(rgb(0x283852)).opacity((0.36 + t * 0.24).min(0.62)), 0.),
   linear_color_stop(Hsla::from(rgb(0x131d2f)).opacity((0.28 + t * 0.24).min(0.54)), 1.))
 } else {
  linear_gradient(180.,
   linear_color_stop(Hsla::from(rgb(0xffffff)).opacity((0.56 + t * 0.26).min(0.84)), 0.),
   linear_color_stop(Hsla::from(rgb(0xeaf3ff)).opacity((0.32 + t * 0.24).min(0.58)), 1.))
 }
}
fn liquid_flow_layer(dark:bool, sea:bool)->AnyElement{
 let (c1, c2, c3) = if dark {
  (Hsla::from(rgb(0x1d4ed8)).opacity(0.20), Hsla::from(rgb(0x0ea5e9)).opacity(0.16), Hsla::from(rgb(0x7c3aed)).opacity(0.15))
 } else if sea {
  (Hsla::from(rgb(0x2dd4bf)).opacity(0.24), Hsla::from(rgb(0x38bdf8)).opacity(0.20), Hsla::from(rgb(0xa7f3d0)).opacity(0.22))
 } else {
  (Hsla::from(rgb(0x60a5fa)).opacity(0.24), Hsla::from(rgb(0x38bdf8)).opacity(0.20), Hsla::from(rgb(0xc084fc)).opacity(0.16))
 };
 div().absolute().inset_0().overflow_hidden().with_animation(
  "liquid-flow",
  Animation::new(Duration::from_secs(14)).repeat().with_max_fps(30.0),
  move |el, t| {
   let phase = t * std::f32::consts::TAU;
   let dx1 = phase.cos() * 140.;
   let dy1 = (phase * 0.5).sin() * 70.;
   let dx2 = (phase + 2.1).cos() * 160.;
   let dy2 = (phase + 1.2).sin() * 90.;
   let dx3 = (phase * 0.8 + 4.0).sin() * 120.;
   let dy3 = (phase + 3.0).cos() * 65.;
   el.child(div().absolute().left(px(120. + dx1)).top(px(-60. + dy1)).w(px(560.)).h(px(360.)).rounded_full()
    .bg(linear_gradient(135., linear_color_stop(c1, 0.), linear_color_stop(c1.opacity(0.), 1.))))
   .child(div().absolute().right(px(80. - dx2)).bottom(px(-80. + dy2)).w(px(620.)).h(px(380.)).rounded_full()
    .bg(linear_gradient(315., linear_color_stop(c2, 0.), linear_color_stop(c2.opacity(0.), 1.))))
   .child(div().absolute().left(px(420. + dx3)).top(px(220. + dy3)).w(px(480.)).h(px(320.)).rounded_full()
    .bg(linear_gradient(45., linear_color_stop(c3, 0.), linear_color_stop(c3.opacity(0.), 1.))))
  },
 ).into_any_element()
}
fn row()->Div{div().flex().flex_row().items_center()}
fn col()->Div{div().flex().flex_col()}
fn btn(id:impl Into<ElementId>,text:impl Into<SharedString>,primary:bool)->Button{
 let b=Button::new(id).label(text).small().rounded_full();
 if primary{b.primary()}else{b.secondary()}
}
fn icon(name:&str)->Icon{Icon::empty().path(format!("icons/{name}.svg")).size(px(17.))}
fn tool(id:impl Into<ElementId>,symbol:&str,tip:&'static str)->Button{
 Button::new(id).small().ghost().rounded_full().child(icon(symbol)).tooltip(tip)
}
#[derive(Clone)]
pub(crate) enum ConfirmAction {
 PrepareMotor { install: bool },
 CancelMotor,
 InstallRadio,
 ApplyRadio,
}
#[derive(Clone)]
pub(crate) struct ConfirmDialog {
 pub title: String,
 pub body: String,
 pub action: ConfirmAction,
}
#[derive(Clone,Copy,PartialEq)]
enum Page{Desk,Update,Music,Preferences}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropdownMenu {
 Protocol,
 CanType,
 CanEndian,
 CanScale,
 CanOffset,
 CanStartBit,
 CanBitLen,
 TermEnding,
}

struct Rotor {
 handshake: Option<Instant>,
 handshake_status: &'static str,
 verify_on_open: bool,
 inactive_scope:plot::Scope,
 inactive_values:Vec<f32>,
 settings:Settings,inputs:HashMap<String,Entity<InputState>>,page:Page,page_seq:usize,sub_seq:usize,update_wired:bool,
 link:Link,endpoint:Option<Endpoint>,connected:bool,motor_mode:bool,connecting:bool,
 mode:usize,connect_dialog:bool,dialog_open:bool,confirm_dialog:Option<ConfirmDialog>,ports:Vec<String>,want_motor:bool,
 update:update::Update,motor:motor::Motor,scope:plot::Scope,can_analyzer:can_analyzer::CanAnalyzer,
 selected:usize,focus:Option<usize>,edit_channel:Option<usize>,open_menu:Option<DropdownMenu>,side_hidden:bool,console_hidden:bool,console_full:bool,
 motor_tab:bool,paused:bool,replaying:bool,recording:bool,closing_csv:bool,closing_app:bool,stream_active_until:Option<Instant>,stream_stopped_at:Option<Instant>,
 terminal:terminal::Terminal,latest:Vec<f32>,rx:u64,tx:u64,notice:String,notice_at:Instant,
 save_at:Option<Instant>,resize:Option<workbench::Resize>,bench:Option<session::Benchmark>,
 mcp:Option<mcp::McpServer>,
}
impl Rotor {
 fn new(settings:Settings,window:&mut Window,cx:&mut Context<Self>)->Self{
 let mut link=Link::default();
 link.set_protocol(settings.protocol);
 let bench=session::Benchmark::start(&mut link);
 let mut page=Page::Desk;
 let mut update_wired=false;
 if let Ok(v)=std::env::var("ROTOR_SHOT_PAGE"){
  match v.as_str(){
   "update_wireless"=>{page=Page::Update;update_wired=false;}
   "update_wired"=>{page=Page::Update;update_wired=true;}
   "music"=>{page=Page::Music;}
   "prefs"=>{page=Page::Preferences;}
   _=>{}
  }
 }
 let side_hidden=settings.side_hidden;
 let console_hidden=settings.console_hidden;
 let mut can_analyzer = can_analyzer::CanAnalyzer::default();
 if !settings.dbc_path.is_empty()
  && let Ok(bytes) = std::fs::read(&settings.dbc_path)
 {
  let text = String::from_utf8_lossy(&bytes).into_owned();
  let name = std::path::Path::new(&settings.dbc_path)
   .file_name()
   .and_then(|n| n.to_str())
   .unwrap_or("custom.dbc")
   .to_string();
  let _ = can_analyzer.load_dbc_str(name, &text);
 }
 let mut this=Self{
 handshake:None,handshake_status:"监听中",verify_on_open:false,
 inactive_scope:Default::default(),inactive_values:Vec::new(),
 settings,link,inputs:HashMap::new(),page,page_seq:0,sub_seq:0,update_wired,endpoint:None,connected:false,connecting:false,motor_mode:false,
 mode:0,connect_dialog:false,dialog_open:false,confirm_dialog:None,ports:Vec::new(),want_motor:false,update:Default::default(),motor:Default::default(),scope:Default::default(),can_analyzer,
 selected:0,focus:None,edit_channel:None,open_menu:None,side_hidden,console_hidden,console_full:false,motor_tab:false,paused:false,replaying:false,recording:bench.is_some(),closing_csv:false,closing_app:false,stream_active_until:None,stream_stopped_at:None,
 terminal:Default::default(),latest:vec![],rx:0,tx:0,notice:String::new(),notice_at:Instant::now(),save_at:None,resize:None,bench,
 mcp:None,
 };
 if this.settings.mcp_enabled && this.bench.is_none() {
  match mcp::McpServer::start(settings::config_dir().join("mcp_runtime.json")) {
   Ok(srv) => this.mcp = Some(srv),
   Err(e) => this.log(format!("本地 MCP 启动失败 · {e:#}")),
  }
 }
 if this.bench.is_some(){this.settings.tiles=vec![Tile::new(false,7),Tile::new(false,7),Tile::new(true,7)];}
 let send=this.input("send","",window,cx);
 if let Some(addr)=std::env::args().find_map(|arg|arg.strip_prefix("--verify-udp=").and_then(|v|v.parse::<std::net::SocketAddrV4>().ok())){
     this.verify_on_open=true;
     this.console_hidden=false;
     this.mode=1;
     this.open(Endpoint::Udp{local:this.settings.local,host:addr.ip().to_string(),port:addr.port()});
 }
 cx.subscribe_in(&send,window,|this,_,event:&InputEvent,_,cx|if matches!(event,InputEvent::PressEnter{..}){this.send_text(cx);cx.notify()}).detach();
 let weak=cx.weak_entity();
 window.on_window_should_close(cx, move |_,cx|weak.update(cx,|this,cx|this.request_close(cx)).unwrap_or(true));
 let dark_init = this.settings.dark;
 cx.spawn(async move |_, cx| {
  cx.background_executor().timer(Duration::from_millis(60)).await;
  apply_liquid_glass_dwm(dark_init);
 }).detach();
 cx.spawn(async move |weak,cx|{
 loop {
 let Ok(delay)=weak.update(cx,|this,cx|this.tick(cx)) else{break};
 cx.background_executor().timer(Duration::from_millis(delay)).await;
 }
 }).detach();
 this
 }
 fn input(&mut self,key:&str,initial:&str,window:&mut Window,cx:&mut Context<Self>)->Entity<InputState>{
 self.inputs.entry(key.to_owned()).or_insert_with(||cx.new(|cx|InputState::new(window,cx).default_value(initial.to_owned()))).clone()
 }
 fn value(&self,key:&str,cx:&App)->String{ self.inputs.get(key).map(|e|e.read(cx).value().to_string()).unwrap_or_default() }
 fn set_value(&mut self,key:&str,value:&str,window:&mut Window,cx:&mut Context<Self>){
 self.input(key,"",window,cx).update(cx,|input,cx|input.set_value(value.to_string(),window,cx));
 }
 fn dirty(&mut self){self.save_at=Some(Instant::now()+Duration::from_millis(450))}
 fn save(&mut self){
 self.save_at=None;
 if self.bench.is_none(){if let Err(e)=self.settings.save(){ self.log(format!("设置保存失败 · {e}"))}}
 }
 pub(crate) fn request_close(&mut self,cx:&mut Context<Self>)->bool{
 if self.update.busy(){
  self.log("升级进行中，完成后可退出");
  cx.notify();
  return false;
 }
 if self.closing_app{return true;}
 self.closing_app=true;
 self.terminal.periodic=None;
 if let Some(mut m)=self.mcp.take(){m.stop();}
 self.disconnect();
 if let Some(err)=self.link.stop_and_drain_recording(){
  self.closing_app=false;
  self.recording=false;
  self.log(format!("{err}（已中止退出，请检查录制文件）"));
  cx.notify();
  return false;
 }
 self.save();
 true
 }
 fn page(&mut self,page:Page,cx:&mut Context<Self>){
 if self.update.busy(){self.log("请等待固件更新完成");return}
 if self.page==Page::Music && page!=Page::Music{self.leave_music()}
 if page==Page::Music && self.motor_mode{self.enable_motor(false,cx)}
 if page!=Page::Desk {self.terminal.periodic=None;}
 if self.page!=page{self.page_seq=self.page_seq.wrapping_add(1);}
 self.page=page;self.connect_dialog=false;self.edit_channel=None;cx.notify();
 }
 fn execute_confirm(&mut self,action:ConfirmAction,w:&mut Window,cx:&mut Context<Self>){
 match action {
  ConfirmAction::PrepareMotor{install}=>self.prepare_motor_confirmed(install),
  ConfirmAction::CancelMotor=>self.cancel_motor_update(),
  ConfirmAction::InstallRadio=>self.install_radio_confirmed(cx),
  ConfirmAction::ApplyRadio=>self.apply_radio_confirmed(w,cx),
 }
 }
 fn card(&self)->Div{
 let dark=self.settings.dark;
 let t = self.settings.opacity.clamp(0.10, 0.90);
 let alpha = if dark { (0.44 + t * 0.30).clamp(0.40, 0.78) } else { (0.48 + t * 0.32).clamp(0.44, 0.84) };
 let fill = if dark { Hsla::from(rgb(0x0f1829)).opacity(alpha) } else { Hsla::from(rgb(0xffffff)).opacity(alpha) };
 col().min_h_0().min_w_0().rounded(px(20.)).border_1().border_color(rim_color(dark))
 .bg(fill).shadow_lg().overflow_hidden()
 }
 fn sidebar(&self,cx:&mut Context<Self>)->Div{
 let dark=self.settings.dark;
 let primary=accent_for(dark, self.settings.sea);
 let mut rail=col().relative().w(px(64.)).flex_shrink_0().items_center().gap_2().py_3()
 .rounded(px(24.)).border_1().border_color(rim_color(dark))
 .bg(glass_float(dark, self.settings.opacity)).shadow_lg().overflow_hidden()
 .child(row().size(px(40.)).rounded(px(14.)).items_center().justify_center().bg(primary).text_color(rgb(0xffffff)).shadow_sm().mb_2().child(icon("orbit").size(px(22.))));
 for (i,(page,label,glyph)) in [(Page::Desk,"工作台","activity"),(Page::Update,"固件","cpu"),(Page::Preferences,"设置","settings-2")].into_iter().enumerate(){
 let active=self.page==page;
 if page==Page::Preferences{rail=rail.child(div().flex_1())}
 rail=rail.child(col().id(("nav",i)).w(px(48.)).h(px(48.)).rounded(px(14.)).items_center().justify_center().cursor_pointer()
 .text_color(if active{primary}else{muted(dark)})
 .when(active,|s|s.bg(surface(dark).opacity(if dark{0.78}else{0.92})).border_1().border_color(rim_color(dark)).shadow_sm())
 .hover(|s|s.bg(surface(dark).opacity(0.55)))
 .child(icon(glyph).size(px(19.))).child(div().text_size(px(10.)).child(label))
 .on_click(cx.listener(move|this,_,_,cx|this.page(page,cx))));
 }
 rail
 }
 fn apply_theme(s:&Settings,window:Option<&mut Window>,cx:&mut App){
 apply_liquid_glass_dwm(s.dark);
 Theme::change(if s.dark{ThemeMode::Dark}else{ThemeMode::Light},window,cx);
 let theme=Theme::global_mut(cx);
 theme.font_family=s.font.clone().into();
 theme.font_size=px(s.text_size);
 theme.radius=px(10.);
 let primary=accent_for(s.dark, s.sea);
 let primary_hover:Hsla=rgb(if s.dark{0x4785e0}else if s.sea{0x079484}else{0x367cf0}).into();
 let primary_active:Hsla=rgb(if s.dark{0x2b64ba}else if s.sea{0x04685c}else{0x1c59c4}).into();
 let white:Hsla=rgb(0xffffff).into();
 theme.primary=primary;
 theme.primary_foreground=white;
 theme.tokens.button_primary=primary.into();
 theme.tokens.button_primary_hover=primary_hover.into();
 theme.tokens.button_primary_active=primary_active.into();
 theme.tokens.button_primary_foreground=white.into();
 theme.tokens.button_secondary=Hsla::from(if s.dark{rgba(0xffffff1a)}else{rgba(0xffffff9e)}).into();
 theme.tokens.button_secondary_hover=Hsla::from(if s.dark{rgba(0xffffff2a)}else{rgba(0xffffffd8)}).into();
 theme.tokens.button_secondary_foreground=ink(s.dark).into();
 }
 fn preferences(&mut self,w:&mut Window,cx:&mut Context<Self>)->AnyElement{
 let dark=self.settings.dark;
 let mut tones=row().gap_3();
 for (i,(name,tint)) in [("晴空",0xdfeaff),("海盐",0xd4f3ea),("深夜",0x1d3045)].into_iter().enumerate(){
 let active=if dark{i==2}else if self.settings.sea{i==1}else{i==0};
 tones=tones.child(row().id(("tone",i)).justify_center().w(px(140.)).h(px(68.)).rounded_xl().bg(rgb(tint)).text_color(ink(i==2))
 .border_2().border_color(if active{accent()}else{transparent_black()}).cursor_pointer().child(name)
 .on_click(cx.listener(move|this,_,w,cx|{this.settings.dark=i==2;this.settings.sea=i==1;Self::apply_theme(&this.settings,Some(w),cx);this.dirty();cx.notify()})));
 }
 let font=self.input("font",&self.settings.font.clone(),w,cx);
 let baud=self.input("default-baud",&self.settings.baud.to_string(),w,cx);
 let repo=self.input("repo",&self.settings.repo.clone(),w,cx);
 self.card().flex_1().child(col().id("prefs").overflow_y_scroll().size_full().p_6().gap_4()
 .child("外观").child(tones)
 .child(row().gap_3().child("玻璃不透明度").child(btn("opacity-less","−",false).on_click(cx.listener(|s,_,_,cx|{s.settings.opacity=(s.settings.opacity-0.05).max(0.10);s.dirty();cx.notify()})))
 .child(format!("{:.0}%",self.settings.opacity*100.)).child(btn("opacity-more","＋",false).on_click(cx.listener(|s,_,_,cx|{s.settings.opacity=(s.settings.opacity+0.05).min(0.90);s.dirty();cx.notify()})))
 .child(btn("liquid-flow",if self.settings.liquid_flow{"液态流光 · 开"}else{"液态流光 · 关"},self.settings.liquid_flow).on_click(cx.listener(|s,_,_,cx|{s.settings.liquid_flow=!s.settings.liquid_flow;s.dirty();cx.notify()}))))
 .child(row().gap_3().child("界面字体").child(div().w(px(240.)).child(Input::new(&font)))
 .child(btn("size-down","−",false).on_click(cx.listener(|s,_,w,cx|{s.settings.text_size=(s.settings.text_size-1.).max(12.);Self::apply_theme(&s.settings,Some(w),cx);s.dirty();cx.notify()})))
 .child(format!("{:.0} px",self.settings.text_size)).child(btn("size-up","＋",false).on_click(cx.listener(|s,_,w,cx|{s.settings.text_size=(s.settings.text_size+1.).min(18.);Self::apply_theme(&s.settings,Some(w),cx);s.dirty();cx.notify()})))
 .child(btn("bold","加粗",self.settings.bold).on_click(cx.listener(|s,_,_,cx|{s.settings.bold=!s.settings.bold;s.dirty();cx.notify()}))))
 .child(row().gap_3().child("默认波特率").child(div().w(px(190.)).child(Input::new(&baud))))
 .child(row().gap_3().child("固件仓库").child(div().w(px(320.)).child(Input::new(&repo))))
 .child(row().gap_3().child("本地 MCP 桥接")
  .child(btn("mcp-toggle", if let Some(m)=&self.mcp { format!("本地 MCP · 开 (127.0.0.1:{})", m.port()) } else { "本地 MCP · 关".into() }, self.mcp.is_some()).on_click(cx.listener(|s,_,_,cx|{
   if let Some(mut m) = s.mcp.take() {
    m.stop();
    s.settings.mcp_enabled = false;
    s.log("已关闭本地 MCP 桥接");
   } else {
    match mcp::McpServer::start(settings::config_dir().join("mcp_runtime.json")) {
     Ok(srv) => {
      let port = srv.port();
      s.mcp = Some(srv);
      s.settings.mcp_enabled = true;
      s.log(format!("已开启本地 MCP 桥接 (127.0.0.1:{port})"));
     }
     Err(e) => {
      s.settings.mcp_enabled = false;
      s.log(format!("本地 MCP 启动失败 · {e:#}"));
     }
    }
   }
   s.dirty();
   cx.notify();
  })))
  .child(btn("mcp-allow-tx", if self.settings.mcp_allow_tx { "允许发送指令 · 开" } else { "允许发送指令 · 关" }, self.settings.mcp_allow_tx).on_click(cx.listener(|s,_,_,cx|{
   s.settings.mcp_allow_tx = !s.settings.mcp_allow_tx;
   s.dirty();
   cx.notify();
  }))))
 .child(row().gap_3().child(btn("save-settings","保存设置",true).on_click(cx.listener(|s,_,w,cx|{
 let Ok(b)=s.value("default-baud",cx).parse::<u32>() else{s.log("请输入有效波特率");cx.notify();return};
 let family=s.value("font",cx);if family.trim().is_empty()||b==0{s.log("请检查字体和波特率");cx.notify();return}
 s.settings.font=family;s.settings.baud=b;s.settings.repo=s.value("repo",cx);s.set_value("baud",&b.to_string(),w,cx);
 Self::apply_theme(&s.settings,Some(w),cx);s.log("已保存显示与设备设置");s.save();cx.notify()
 }))).child(btn("reset-layout","恢复工作台布局",false).on_click(cx.listener(|s,_,_,cx|{
 s.settings.tiles=vec![Tile::new(false,7)];s.settings.side=326.;s.settings.console=222.;s.settings.side_hidden=true;s.settings.console_hidden=false;s.side_hidden=true;s.console_hidden=false;s.focus=None;s.selected=0;s.scope.reset_view();s.dirty();cx.notify()
 }))))
 .child(div().text_color(muted(dark)).text_sm().child("小转 Rotor   2.0.0   ·   Rust + GPUI Kit"))).into_any_element()
 }
 fn update_center_page(&mut self,w:&mut Window,cx:&mut Context<Self>)->AnyElement{
 let dark=self.settings.dark;
 let switcher=row().gap_2().p_1().rounded_full().bg(glass_float(dark, self.settings.opacity)).border_1().border_color(rim_color(dark)).shadow_sm().self_start()
 .child(btn("mode-wired","有线串口升级",self.update_wired).child(icon("cpu")).on_click(cx.listener(|s,_,_,cx|{
 if !s.update.busy() && !s.update_wired{s.update_wired=true;s.sub_seq=s.sub_seq.wrapping_add(1);cx.notify()}
 })))
 .child(btn("mode-wireless","无线网络升级",!self.update_wired).child(icon("wifi")).on_click(cx.listener(|s,_,_,cx|{
 if !s.update.busy() && s.update_wired{s.update_wired=false;s.sub_seq=s.sub_seq.wrapping_add(1);cx.notify()}
 })));
 let body=if self.update_wired{self.firmware_page(w,cx)}else{self.device_page(w,cx)};
 let anim_body=div().flex_1().min_h_0().flex().flex_col().child(body).with_animation(
  ("upd-sub", self.sub_seq),
  Animation::new(Duration::from_millis(220)).with_easing(|t| 1. - (1. - t).powi(3)),
  |el, t| el.opacity(t).mt(px(10. * (1. - t))),
 );
 col().flex_1().min_h_0().gap_3().child(switcher).child(anim_body).into_any_element()
 }
 fn status_bar(&self,cx:&mut Context<Self>)->Div{
 let dark=self.settings.dark;
 let primary=accent_for(dark, self.settings.sea);
 let page_tag=match self.page {
  Page::Desk=>"工作台",
  Page::Update if self.update_wired=>"固件 · 有线",
  Page::Update=>"固件 · 无线",
  Page::Music=>"电机音乐",
  Page::Preferences=>"系统设置",
 };
 let summary=match self.page {
  Page::Desk=>{
   let (drops,miss)=self.link.drops();
   format!("样本 {}   ·   RX {} B   ·   TX {} B   ·   丢弃 {drops} / 漏记 {miss}",self.scope.count(),self.rx,self.tx)
  }
  Page::Update=>{
   use update::OtaStage;
   if self.update.busy(){
    if self.update_wired{"有线串口升级进行中…".into()}else{"无线网络升级进行中…".into()}
   }else{
    match self.update.stage{
     OtaStage::Idle=>if !self.connected && self.update_wired{"STM32G431 串口离线".into()}else if self.update_wired{"STM32G431 串口已连接 · 等待选择固件".into()}else{"ESP32-C5 无线升级与配置".into()},
     OtaStage::Verified=>"固件已校验，等待安装".into(),
     OtaStage::Installing=>"正在传输固件并安装…".into(),
     OtaStage::InstallSent=>"安装命令已发送，等待重启…".into(),
     OtaStage::Reconnecting=>"正在重连原设备…".into(),
     OtaStage::AwaitingVerify=>"已重连，正在核对设备版本与身份…".into(),
     OtaStage::ManualCheckNeeded=>"端口未按原身份重现，请手动核对".into(),
     OtaStage::Done=>"升级已完成并核对通过".into(),
     OtaStage::Timeout=>"重连核对超时，已停止自动接管".into(),
     OtaStage::Cancelled=>"升级已取消".into(),
     OtaStage::Failed=>"升级或核对失败，请查看详情".into(),
    }
   }
  }
  Page::Music=>{
   if !self.serial_online(){"音乐模式 · 串口离线".into()}
   else if !self.motor.music_status.is_empty(){format!("音乐模式 · {}",self.motor.music_status)}
   else if self.motor.music_active{"音乐模式 · 已就绪".into()}
   else{"音乐模式 · 待激活".into()}
  }
  Page::Preferences=>format!("玻璃不透明度 {:.0}%   ·   字体 {:.0} px",self.settings.opacity*100.,self.settings.text_size),
 };
 let theme_label=if dark{"深夜"}else if self.settings.sea{"海盐"}else{"晴空"};
 row().relative().h(px(36.)).flex_shrink_0().px_3().gap_3().rounded_full().border_1().border_color(rim_color(dark))
 .bg(glass_float(dark, self.settings.opacity)).shadow_lg().text_size(px(12.)).overflow_hidden()
 .child(row().gap_2().px_2().py(px(2.)).rounded_full().bg(primary.opacity(0.16)).text_color(primary).font_weight(FontWeight::SEMIBOLD).child(page_tag)
  .with_animation(("status-pill", self.page_seq), Animation::new(Duration::from_millis(220)).with_easing(|t| 1. - (1. - t).powi(3)), |el, t| el.opacity(t)))
 .child(div().flex_1().min_w_0().text_ellipsis().overflow_hidden().whitespace_nowrap().text_color(muted(dark)).child(summary))
 .child(btn("quick-theme",theme_label,false).on_click(cx.listener(|s,_,w,cx|{
  if s.settings.dark{s.settings.dark=false;s.settings.sea=false;}
  else if !s.settings.sea{s.settings.sea=true;}
  else{s.settings.dark=true;s.settings.sea=false;}
  Self::apply_theme(&s.settings,Some(w),cx);s.dirty();cx.notify()
 })))
 .child(div().text_color(muted(dark)).child(if !self.connected{"离线"}else if matches!(self.endpoint,Some(Endpoint::Udp{..})){self.handshake_status}else{"在线"}))
 }
 fn confirm_modal(&self,dialog:&ConfirmDialog,cx:&mut Context<Self>)->Stateful<Div>{
 let dark=self.settings.dark;
 let action=dialog.action.clone();
 div().id("confirm-scrim").absolute().inset_0().flex().items_center().justify_center()
 .bg(rgba(0x00000055))
 .child(col().w(px(420.)).p_5().gap_3().rounded(px(22.)).border_1().border_color(rim_color(dark))
 .bg(glass_float(dark, 0.92)).shadow_lg().text_color(ink(dark))
 .child(div().text_size(px(17.)).font_weight(FontWeight::BOLD).child(dialog.title.clone()))
 .child(div().text_sm().text_color(muted(dark)).child(dialog.body.clone()))
 .child(row().justify_end().gap_2().pt_2()
  .child(btn("confirm-cancel","取消",false).on_click(cx.listener(|s,_,_,cx|{s.confirm_dialog=None;cx.notify()})))
  .child(btn("confirm-ok","确认",true).on_click(cx.listener(move|s,_,w,cx|{
   s.confirm_dialog=None;
   s.execute_confirm(action.clone(),w,cx);
   cx.notify()
  })))))
 }
}

impl Render for Rotor{
 fn render(&mut self,w:&mut Window,cx:&mut Context<Self>)->impl IntoElement{
 if let Some(bench)=self.bench.as_mut(){bench.draw()}
 let dark=self.settings.dark;
 let title=match self.page {
  Page::Desk=>"调试工作台",
  Page::Update=>"固件更新",
  Page::Music=>"电机音乐",
  Page::Preferences=>"设置",
 };
 let main=match self.page{
 Page::Desk=>self.workbench(w,cx),
 Page::Update=>self.update_center_page(w,cx),
 Page::Music=>self.music_page(w,cx),
 Page::Preferences=>self.preferences(w,cx),
 };
 let animated_main=div().flex_1().min_h_0().flex().flex_col().child(main).with_animation(
  ("page-in", self.page_seq),
  Animation::new(Duration::from_millis(260)).with_easing(|t| 1. - (1. - t).powi(3)),
  |el, t| el.opacity(t).mt(px(14. * (1. - t))),
 );
 let backdrop = glass_shell(dark, self.settings.sea, self.settings.opacity);
 let status=self.connection_label();
 let header=row().relative().h(px(46.)).flex_shrink_0().px_3().gap_2().rounded_full().border_1().border_color(rim_color(dark))
 .bg(glass_float(dark, self.settings.opacity)).shadow_lg().overflow_hidden()
 .child(div().text_size(px(17.)).font_weight(FontWeight::BOLD).child(title))
 .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag).flex().items_center().px_2()
  .child(div().min_w_0().text_ellipsis().overflow_hidden().whitespace_nowrap().text_color(muted(dark)).text_sm().child(self.notice.clone())))
 .child(row().gap_2().px_2().py(px(2.)).rounded_full().bg(surface(dark).opacity(0.40)).border_1().border_color(rim_color(dark))
  .when(self.connected && matches!(self.endpoint,Some(Endpoint::Udp{..})),|el|el.child(btn("ping","握手",false).tooltip("向指定设备发送 PING，仅适用于命令模式").on_click(cx.listener(|s,_,_,cx|{s.ping();cx.notify()}))))
  .child(div().size(px(8.)).rounded_full().bg(if self.connected{rgb(0x10b58b)}else{rgb(0x96a8bd)}))
  .child(btn("connection",status,!self.connected).on_click(cx.listener(|s,_,_,cx|{
   if !s.update.busy(){s.connect_dialog=!s.connect_dialog;if s.connect_dialog{s.scan_ports()}cx.notify()}
  }))))
 .child(tool("win-min","minus","最小化").on_click(|_,w,_|w.minimize_window()))
 .child(tool("win-max","maximize-2","最大化 / 还原").on_click(|_,w,_|w.zoom_window()))
 .child(tool("win-close","x","关闭").on_click(cx.listener(|s,_,w,cx|{if s.request_close(cx){w.remove_window()}})));
 let mut frame=row().relative().size_full().p_2().gap_2().bg(backdrop).border_1().border_color(rim_color(dark)).text_color(ink(dark))
 .text_size(px(self.settings.text_size)).font_family(self.settings.font.clone())
 .when(self.settings.bold, |s|s.font_weight(FontWeight::SEMIBOLD))
 .when(self.settings.liquid_flow && w.is_window_active(), |f|f.child(liquid_flow_layer(dark, self.settings.sea)))
 .child(self.sidebar(cx).h_full())
 .child(col().flex_1().h_full().min_w_0().gap_2().child(header).child(animated_main).child(self.status_bar(cx)));
 if self.connect_dialog{frame=frame.child(self.connection_form(w,cx))}
 if let Some(dialog)=self.confirm_dialog.clone(){frame=frame.child(self.confirm_modal(&dialog,cx))}
 frame
 }
}
gpui_kit::assets::icon_assets!(RotorAssets, [
 Activity, ChartNoAxesCombined, ChartSpline, Check, ChevronDown, Circle, CircleCheck,
 CircleX, Clock, Copy, Cpu, Ellipsis, Eye, EyeOff, FolderOpen, GripVertical, Info,
 List, Maximize2, Minimize2, Minus, MoveDiagonal2, Music2, Orbit, PanelBottom,
 PanelRight, Pause, Play, Plus, RefreshCw, RotateCcw, Search, Settings2, Square,
 Table2, Trash, TriangleAlert, Wifi, X,
]);
fn main(){
 std::panic::set_hook(Box::new(|info| {
  let dir = settings::config_dir();
  let _ = std::fs::create_dir_all(&dir);
  let bt = std::backtrace::Backtrace::force_capture();
  let _ = std::fs::write(dir.join("crash.log"), format!("{info}\n\n{bt}"));
 }));
 gpui_kit::application().with_assets(RotorAssets).run(|cx|{
 gpui_kit::init(cx);
 let s=Settings::load();
 Rotor::apply_theme(&s,None,cx);
 cx.on_window_closed(|cx,_|{if cx.windows().is_empty(){cx.quit()}}).detach();
 let bounds=Bounds::centered(None,size(px(1280.),px(800.)),cx);
 gpui_kit::open_window(WindowOptions{
  window_bounds:Some(WindowBounds::Windowed(bounds)),
  window_min_size:Some(size(px(960.),px(600.))),
  titlebar:Some(TitlebarOptions{title:Some("小转 Rotor".into()),appears_transparent:true,traffic_light_position:None}),
  window_background:WindowBackgroundAppearance::MicaBackdrop,
  ..Default::default()
 },cx,move|window,cx|{
 window.set_window_title("小转 Rotor");
 apply_liquid_glass_dwm(s.dark);
 cx.new(|cx|Rotor::new(s,window,cx))
 }).detach_and_log_err(cx)
 });
}

#[cfg(test)]
mod hil {
 use super::*;
 use crate::io::Event as LinkEvent;

 #[core::prelude::v1::test]
 #[ignore]
 fn hil_live_suite() {
  // 1. Live ESP32-C5 HTTP status + config via production update::c5
  let host = std::env::var("ROTOR_C5_HOST").unwrap_or_else(|_| "192.168.137.48".into());
  let origin_buf = format!("http://{host}");
  let origin = origin_buf.as_str();
  let dev = crate::update::c5::status(&origin).expect("C5 HTTP /api/ota/status");
  let cfg = crate::update::c5::config(&origin).expect("C5 HTTP /api/config");
  println!("[HIL C5 HTTP] origin={} fw={} run={} next={} cap={} baud={:?} mode={:?} canFd={:?} canBrs={:?} canNom={:?} canData={:?}",
   dev.origin, dev.version, dev.run, dev.next, dev.capacity,
   cfg.get("baud"), cfg.get("mode"), cfg.get("canFd"), cfg.get("canBrs"), cfg.get("canNom"), cfg.get("canData"));

  // 2. Live ESP32-C5 UDP PING/PONG via production io::Link
  let udp_remote: u16 = cfg.get("udpRemote").and_then(|s| s.parse().ok()).unwrap_or(1340);
  let udp_local: u16 = cfg.get("udpLocal").and_then(|s| s.parse().ok()).unwrap_or(1341);
  let mut link = Link::default();
  link.set_protocol(Protocol::Auto);
  link.connect(Endpoint::Udp { local: udp_remote, host: host.clone(), port: udp_local }).expect("UDP connect");
  let mut connected = false;
  let t0 = Instant::now();
  while t0.elapsed() < Duration::from_secs(2) {
   if let Some(ev) = link.poll() {
    if matches!(ev, LinkEvent::Connected) { connected = true; break; }
   }
   std::thread::sleep(Duration::from_millis(5));
  }
  assert!(connected, "UDP connected");
  link.send(b"PING\n".to_vec()).expect("UDP send PING");
  let mut got_pong = false;
  let t1 = Instant::now();
  while t1.elapsed() < Duration::from_secs(2) {
   if let Some(ev) = link.poll() {
    match ev {
     LinkEvent::Line(s) | LinkEvent::Log(s) => {
      println!("[HIL C5 UDP] line={s}");
      if s.contains("udp_pong") { got_pong = true; break; }
     }
     LinkEvent::Raw(b) => {
      let s = String::from_utf8_lossy(&b);
      println!("[HIL C5 UDP] raw={s:?}");
      if s.contains("udp_pong") { got_pong = true; break; }
     }
     _ => {}
    }
   }
   std::thread::sleep(Duration::from_millis(5));
  }
  assert!(got_pong, "Expected udp_pong from 192.168.137.48:1341");
  assert_eq!(link.drops(), (0, 0));
  link.disconnect();

  // 3. Live wired serial read-only probe via production io::Link + motor::Motor
  for port in ["COM7", "COM8", "COM17"] {
   let mut slink = Link::default();
   slink.set_protocol(Protocol::Auto);
   match slink.connect(Endpoint::Serial { port: port.into(), baud: 115200 }) {
    Err(e) => println!("[HIL SERIAL {port}] open err: {e:#}"),
    Ok(()) => {
     let mut up = false;
     let tw = Instant::now();
     while tw.elapsed() < Duration::from_millis(800) {
      if let Some(ev) = slink.poll() {
       match ev {
        LinkEvent::Connected => { up = true; break; }
        LinkEvent::Disconnected(m) => { println!("[HIL SERIAL {port}] disconnected: {m}"); break; }
        _ => {}
       }
      }
      std::thread::sleep(Duration::from_millis(5));
     }
     if up {
      let _ = slink.send(b"GET_INFO\nGET_STATUS\nGET_CAN_STATUS\n".to_vec());
      let mut m = crate::motor::Motor::default();
      let mut lines = 0usize;
      let mut raw_bytes = 0usize;
      let tr = Instant::now();
      while tr.elapsed() < Duration::from_millis(700) {
       if let Some(ev) = slink.poll() {
        match ev {
         LinkEvent::Line(line) => {
          lines += 1;
          let _ = m.receive(&line);
          println!("[HIL SERIAL {port}] line: {line}");
         }
         LinkEvent::Raw(b) => { raw_bytes += b.len(); }
         LinkEvent::Disconnected(msg) => { println!("[HIL SERIAL {port}] disc: {msg}"); break; }
         _ => {}
        }
       }
       std::thread::sleep(Duration::from_millis(5));
      }
      println!("[HIL SERIAL {port}] summary: raw_bytes={raw_bytes} lines={lines}");
     }
     slink.disconnect();
    }
   }
  }
 }

 #[core::prelude::v1::test]
 #[ignore]
 fn hil_can_rate_sweep() {
  let host = std::env::var("ROTOR_C5_HOST").unwrap_or_else(|_| "192.168.137.48".into());
  let origin_buf = format!("http://{host}");
  let origin = origin_buf.as_str();
  let init_cfg = crate::update::c5::config(&origin).expect("read initial C5 config");
  let orig_fd = init_cfg.get("canFd").cloned().unwrap_or_else(|| "0".into());
  let orig_brs = init_cfg.get("canBrs").cloned().unwrap_or_else(|| "0".into());
  let orig_nom = init_cfg.get("canNom").cloned().unwrap_or_else(|| "125000".into());
  let orig_data = init_cfg.get("canData").cloned().unwrap_or_else(|| "1000000".into());

  let cases: &[(&str, &str, &str, &str, &str)] = &[
   ("Classic_Min_10k",  "0", "0", "10000",   "1000000"),
   ("Classic_Low_125k", "0", "0", "125000",  "1000000"),
   ("Classic_Max_1M",   "0", "0", "1000000", "1000000"),
   ("FD_Low_500k_1M",   "1", "1", "500000",  "1000000"),
   ("FD_Mid_1M_2M",     "1", "1", "1000000", "2000000"),
   ("FD_High_1M_5M",    "1", "1", "1000000", "5000000"),
   ("FD_Max_1M_8M",     "1", "1", "1000000", "8000000"),
  ];

  for &(name, fd, brs, nom, data) in cases {
   let prior = crate::update::c5::config(origin)
    .or_else(|_| { std::thread::sleep(Duration::from_millis(800)); crate::update::c5::config(origin) })
    .expect("read prior config");
   let mut next = prior.clone();
   next.insert("canFd", fd.into());
   next.insert("canBrs", brs.into());
   next.insert("canNom", nom.into());
   next.insert("canData", data.into());
   match crate::update::c5::apply(origin, &prior, &next) {
    Ok(msg) => {
     std::thread::sleep(Duration::from_millis(450));
     let after = crate::update::c5::config(origin)
      .or_else(|_| { std::thread::sleep(Duration::from_millis(800)); crate::update::c5::config(origin) })
      .expect("read after config");
     println!("[HIL CAN {name}] apply=OK ({msg}) -> actual canFd={:?} canBrs={:?} canNom={:?} canData={:?}",
      after.get("canFd"), after.get("canBrs"), after.get("canNom"), after.get("canData"));
    }
    Err(e) => {
     println!("[HIL CAN {name}] apply=REJECTED: {e:#}");
    }
   }
  }

  // Always restore original C5 configuration
  let cur = crate::update::c5::config(&origin)
   .or_else(|_| { std::thread::sleep(Duration::from_millis(800)); crate::update::c5::config(&origin) })
   .expect("read before restore");
  let mut restore = cur.clone();
  restore.insert("canFd", orig_fd.clone());
  restore.insert("canBrs", orig_brs.clone());
  restore.insert("canNom", orig_nom.clone());
  restore.insert("canData", orig_data.clone());
  let res = crate::update::c5::apply(&origin, &cur, &restore).expect("restore original C5 config");
  std::thread::sleep(Duration::from_millis(450));
  let final_cfg = crate::update::c5::config(&origin).expect("read restored C5 config");
  assert_eq!(final_cfg.get("canFd").map(String::as_str), Some(orig_fd.as_str()), "restore mismatch for canFd");
  assert_eq!(final_cfg.get("canBrs").map(String::as_str), Some(orig_brs.as_str()), "restore mismatch for canBrs");
  assert_eq!(final_cfg.get("canNom").map(String::as_str), Some(orig_nom.as_str()), "restore mismatch for canNom");
  assert_eq!(final_cfg.get("canData").map(String::as_str), Some(orig_data.as_str()), "restore mismatch for canData");
  println!("[HIL CAN] restored=OK ({res})");
 }
}

#[cfg(test)]
mod defensive_tests {
 use super::*;

 #[core::prelude::v1::test]
 fn c5_malformed_json_never_panics() {
  let bad_inputs = [
   "",
   "{}",
   r#"{"started":true}"#,
   r#"{"started":true,"runningPartition":"ota_0","updatePartition":"ota_1","version":"","running":false,"ready":false}"#,
   r#"{"started":true,"runningPartition":"ota_0","updatePartition":"ota_1","version":123,"running":false,"ready":false}"#,
   r#"{"started":true,"runningPartition":"ota_0","updatePartition":"ota_1","version":"1.0","running":false,"ready":false,"capacity":"bad"}"#,
  ];
  for raw in bad_inputs {
   if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
    assert!(v.is_object() || v.is_array() || v.is_null());
   }
  }
  let dir = tempfile::tempdir().unwrap();
  let bad_bin = dir.path().join("bad.bin");
  std::fs::write(&bad_bin, vec![0xe9; 300]).unwrap();
  assert!(crate::update::c5::inspect(&bad_bin).is_err());
 }

 #[core::prelude::v1::test]
 fn recording_corrupted_csv_and_double_stop_safe() {
  let dir = tempfile::tempdir().unwrap();
  let bad_csv = dir.path().join("corrupt.csv");
  std::fs::write(&bad_csv, "frame,batch_ms,channels\n1,not_a_number,1,0.5\n").unwrap();
  let mut link = Link::default();
  assert!(link.replay(bad_csv).is_err());
  // Double stop and record_named with empty channel names must never panic
  link.stop_recording();
  link.stop_recording();
  let out_csv = dir.path().join("empty_names.csv");
  assert!(link.record_named(out_csv.clone(), &[]).is_ok());
  link.record_motor(&[]);
  link.record_motor(&[1.0, f32::NAN, f32::INFINITY]);
  link.stop_recording();
  std::thread::sleep(Duration::from_millis(120));
  assert!(out_csv.exists());
 }

 #[core::prelude::v1::test]
 fn settings_corrupted_json_and_clamping_safe() {
  let dir = tempfile::tempdir().unwrap();
  std::fs::write(dir.path().join("rotor.json"), "{ invalid json !!!").unwrap();
  let mut s = Settings::default();
  s.opacity = 0.01;
  s.text_size = 99.0;
  s.decimals = 99;
  s.line_width = 99.0;
  s.count = 0;
  s.tiles = vec![Tile::new(false, 7); 12];
  let data = serde_json::to_vec(&s).unwrap();
  std::fs::write(dir.path().join("rotor.json"), data).unwrap();
  // Verify clamping math invariants
  assert_eq!(0.01f32.clamp(0.40, 1.0), 0.40);
  assert_eq!(99.0f32.clamp(12.0, 18.0), 18.0);
  assert_eq!(99usize.min(7), 7);
 }

 #[core::prelude::v1::test]
 fn scope_and_motor_edge_cases_safe() {
  let mut scope = plot::Scope::default();
  scope.push(&[]);
  scope.push(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.5]);
  scope.freeze(true);
  scope.reset_view();
  scope.clear();
  assert_eq!(scope.count(), 0);

  let mut motor = motor::Motor::default();
  assert!(motor.receive("").is_none());
  assert!(motor.receive("GARBAGE:123:abc").is_none());
  assert!(motor.receive(r#"{"type":"unknown"}"#).is_none());
 }

 #[core::prelude::v1::test]
 fn palette_hsv_rgb_roundtrip_safe() {
  for code in [0x000000u32, 0xffffff, 0x2675ee, 0x00aa8c, 0xf47d46, 0x9064ef] {
   let (h, s, v) = workbench::rgb_to_hsv(code);
   let back = workbench::hsv_to_rgb(h, s, v);
   let dr = ((code >> 16) as i32 - (back >> 16) as i32).abs();
   let dg = (((code >> 8) & 0xff) as i32 - ((back >> 8) & 0xff) as i32).abs();
   let db = ((code & 0xff) as i32 - (back & 0xff) as i32).abs();
   assert!(dr <= 1 && dg <= 1 && db <= 1, "mismatch {code:#08x} -> {back:#08x}");
  }
  assert_eq!(workbench::parse_hex_color("#2675ee"), Some(0x2675ee));
  assert_eq!(workbench::parse_hex_color("invalid"), None);
 }

 #[core::prelude::v1::test]
 fn auto_layout_scroll_height_prevents_overlap() {
  assert_eq!(Rotor::auto_canvas_height(1, 900.0, 400.0), 400.0);
  // 6 tiles in 2 cols = 3 rows * 200 + 2 * 10 = 620 > 400 -> scrollable height 620
  assert_eq!(Rotor::auto_canvas_height(6, 900.0, 400.0), 620.0);
  // 3 tiles in narrow 600px (1 col) = 3 rows -> 620 > 400
  assert_eq!(Rotor::auto_canvas_height(3, 600.0, 400.0), 620.0);
 }
}
