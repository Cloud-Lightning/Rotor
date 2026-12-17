use super::*;
use crate::io::Event as LinkEvent;
use std::{io::Write,net::TcpListener,path::PathBuf,thread};

/// Opt-in loopback performance check. The same reader, parser, recorder and UI run as in a live session.
pub struct Benchmark{start:Instant, folder:PathBuf, draws:usize}
impl Benchmark{
 pub fn start(link:&mut Link)->Option<Self>{
 let dir=std::env::var_os("ROTOR_BENCH_DIR").map(PathBuf::from)?;
 std::fs::create_dir_all(&dir).ok()?;
 let socket=TcpListener::bind("127.0.0.1:0").ok()?;
 socket.set_nonblocking(true).ok()?;
 let address=socket.local_addr().ok()?;
 link.set_protocol(Protocol::A55a);
 link.record(dir.join("trace.csv")).ok()?;
 link.connect(Endpoint::Tcp{host:"127.0.0.1".into(),port:address.port()}).ok()?;
 thread::spawn(move||{
 let until=Instant::now()+Duration::from_secs(6);
 let mut stream=loop{if let Ok((s,_))=socket.accept(){break s}
 if Instant::now()>until{return}thread::sleep(Duration::from_millis(5));};
 let _=stream.set_nodelay(true);
 thread::sleep(Duration::from_secs(2));
 let start=Instant::now();
 for batch in 0..800{
 let mut buf=Vec::with_capacity(800);
 for n in batch*50..(batch+1)*50{
 buf.extend_from_slice(&[0xA5, 0x5A, 3, 0, 12, 0]);
 let start_sum = buf.len() - 4;
 for j in 0..3{let v=(n as f32/40.+j as f32*std::f32::consts::TAU/3.).sin();buf.extend_from_slice(&v.to_le_bytes());}
 let sum = buf[start_sum..].iter().fold(0u8, |s, b| s.wrapping_add(*b));
 buf.push(sum);
 }
 if stream.write_all(&buf).is_err(){return}
 thread::sleep(Duration::from_millis((batch+1)*10).saturating_sub(start.elapsed()));
 }
 });
 Some(Self{start:Instant::now(),folder:dir,draws:0})
 }
 pub fn draw(&mut self){
 if (2000..10000).contains(&self.start.elapsed().as_millis()){self.draws+=1}
 }
}

impl Rotor {
 pub(crate) fn log(&mut self,message:impl Into<String>){
 self.notice=message.into();self.notice_at=Instant::now();self.terminal.push("LOG",self.notice.as_bytes());
 }
 pub(crate) fn send_bytes(&mut self,data:Vec<u8>)->bool{
 if let Err(e)=self.link.send(data.clone()){self.log(format!("{e:#}"));return false}
 self.tx+=data.len() as u64;self.terminal.push("TX",&data);true
 }
 pub(crate) fn serial_endpoint(&self)->Option<(String,u32)>{
 if self.connected && let Some(Endpoint::Serial{port,baud})=&self.endpoint{return Some((port.clone(),*baud))}
 None
 }
 pub(crate) fn serial_online(&self)->bool{self.connected && matches!(self.endpoint,Some(Endpoint::Serial{..})) && !self.update.busy()}
 pub(crate) fn enable_motor(&mut self,on:bool,cx:&mut Context<Self>){
 if self.motor_mode==on{return}
 if on && (!self.serial_online() || self.page==Page::Music){self.log("请先在工作台连接电机串口");cx.notify();return}
 self.clear_scope();
 if on {
 self.leave_music();
 self.motor_mode=true;
 self.link.set_protocol(Protocol::Auto);
 self.motor_connected(cx);
 self.motor_tab=true;
 self.settings.count=self.settings.count.max(9);
 }else{
 self.motor_disconnect();self.motor_mode=false;self.link.set_protocol(self.settings.protocol);
 }
 self.terminal.periodic=None;
 cx.notify()
 }
 pub(crate) fn disconnect(&mut self){
 self.handshake=None;
 self.handshake_status="监听中";
 self.leave_music();
 self.motor_disconnect();
 self.motor_mode=false;self.terminal.periodic=None;
 self.link.disconnect();
 if self.recording{self.stop_csv()}
 self.connected=false;self.connecting=false;self.endpoint=None;self.want_motor=false;
 self.stream_active_until=None;
 self.stream_stopped_at=None;
 self.link.set_protocol(self.settings.protocol);
 }
 pub(crate) fn reconnect_serial(&mut self,port:String,baud:u32){
 self.want_motor=true;
 self.open(Endpoint::Serial{port,baud});
 }
 pub(crate) fn reconnect_generic_serial(&mut self,port:String,baud:u32){
 self.want_motor=false;
 self.open(Endpoint::Serial{port,baud});
 }
 pub(super) fn ping(&mut self){
 if self.handshake.is_some() || self.update.busy(){return}
 if !matches!(&self.endpoint,Some(Endpoint::Udp{host,port,..}) if !host.is_empty() && *port>0){
     self.log("握手需要指定设备地址和端口");return
 }
 if self.send_bytes(b"PING\n".to_vec()){
     self.handshake=Some(Instant::now());
     self.handshake_status="等待应答";
 }
 }
 pub(super) fn open(&mut self,endpoint:Endpoint){
 match self.link.connect_with_can(endpoint.clone(),self.settings.can_port){
 Ok(())=>{self.connecting=true;self.endpoint=Some(endpoint);self.connect_dialog=false;self.log("正在连接…")}
 Err(e)=>self.log(format!("{e:#}"))
 }
 }
 pub(super) fn connection_label(&self)->String{
 if self.connecting{return "连接中…".into()}
 if !self.connected{return "连接设备".into()}
 match &self.endpoint{
 Some(Endpoint::Serial{port,baud})=>format!("{port}  ·  {baud}  ·  {}",if self.motor_mode{"电机"}else{"通用"}),
 Some(Endpoint::Udp{local,host,port})=>format!("UDP  {local} → {host}:{port}"),
 Some(Endpoint::Tcp{host,port})=>format!("TCP  {host}:{port}"),
 None=>"本地回环".into(),
 }
 }
 pub(super) fn scan_ports(&mut self){
 self.ports=serialport::available_ports().unwrap_or_default().into_iter().map(|v|v.port_name).collect();
 self.ports.sort_by_key(|p|p.trim_start_matches("COM").parse::<u32>().unwrap_or(0));
 }
 fn connect_input(&mut self,cx:&mut Context<Self>){
 if self.connected||self.connecting||self.update.busy(){return}
 let port=self.value("port",cx).trim().to_string();
 let host=self.value("host",cx).trim().to_string();
 let address=match self.mode{
 0=>{
 let baud=self.value("baud",cx).trim().parse::<u32>().unwrap_or(0);
 if port.is_empty()||baud==0{self.log("检查串口与波特率");cx.notify();return}
 self.settings.port=port.clone();self.settings.baud=baud;
 Endpoint::Serial{port,baud}
 }
 1=>{
 let local=self.value("local",cx).trim().parse().unwrap_or(0);
 let Ok(can_port)=self.value("can-port",cx).trim().parse::<u16>() else {
 self.log("CAN 端口应为 0–65535，0 表示关闭");cx.notify();return
 };
 self.settings.can_port=can_port;
 let port=self.value("remote",cx).trim().parse().unwrap_or(0);
 if local==0||(!host.is_empty() && port==0){self.log("端口范围为 1–65535");cx.notify();return}
 self.settings.local=local;self.settings.remote=port;self.settings.host=host.clone();
 Endpoint::Udp{local,host,port}
 }
 _=>{
 let port=self.value("tcp",cx).trim().parse().unwrap_or(0);
 if host.is_empty()||port==0{self.log("请填写 TCP 主机和端口");cx.notify();return}
 self.settings.tcp_port=port;self.settings.host=host.clone();Endpoint::Tcp{host,port}
 }};
 self.dirty();self.open(address);cx.notify()
 }
 pub(super) fn connection_form(&mut self,w:&mut Window,cx:&mut Context<Self>)->AnyElement{
 let dark=self.settings.dark;
 let mut panel=self.card().bg(crate::glass_float(dark, self.settings.opacity)).w(px(434.)).p_5().gap_3().shadow_lg().occlude()
 .child(row().justify_between().child(div().text_lg().font_weight(FontWeight::BOLD).child("设备连接")).child(tool("dismiss","x","关闭").on_click(cx.listener(|s,_,_,cx|{s.connect_dialog=false;cx.notify()}))));
 if self.connected||self.connecting{
 panel=panel.child(self.connection_label());
 if self.serial_online() && self.page!=Page::Music{panel=panel.child(btn("session-profile",if self.motor_mode{"切回通用串口"}else{"启用电机协议"},false).on_click(cx.listener(|s,_,_,cx|s.enable_motor(!s.motor_mode,cx))))}
 panel=panel.child(btn("disconnect","断开连接",true).on_click(cx.listener(|s,_,_,cx|{s.disconnect();s.connect_dialog=false;s.log("已断开");cx.notify()})));
 }else{
 let mut tabs=row().gap_2();
 for (i,label) in ["串口","UDP","TCP"].into_iter().enumerate(){
 tabs=tabs.child(btn(("link",i),label,self.mode==i).on_click(cx.listener(move|s,_,_,cx|{s.mode=i;s.want_motor=false;cx.notify()})))
 }
 panel=panel.child(tabs);
 let mut fields=vec![];
 if self.mode==0{
 let default_port=if self.settings.port.is_empty(){self.ports.first().cloned().unwrap_or_default()}else{self.settings.port.clone()};
 let active_port={
 let v=self.value("port",cx);
 if v.trim().is_empty(){default_port.clone()}else{v.trim().to_string()}
 };
 let mut list=row().flex_wrap().gap_1().child(tool("rescan","refresh-cw","刷新串口").on_click(cx.listener(|s,_,_,cx|{s.scan_ports();cx.notify()})));
 for (i,p) in self.ports.iter().enumerate(){
 let name=p.clone();
 let selected=active_port.eq_ignore_ascii_case(p);
 list=list.child(btn(("port",i),p.clone(),selected).on_click(cx.listener(move|s,_,w,cx|{s.settings.port=name.clone();s.set_value("port",&name,w,cx);cx.notify()})));
 }
 panel=panel.child(list);
 fields.push(("端口","port",default_port));
 fields.push(("波特率","baud",self.settings.baud.to_string()));
 if self.page!=Page::Music{
 panel=panel.child(row().gap_2().child(btn("silent","通用串口",!self.want_motor).on_click(cx.listener(|s,_,_,cx|{s.want_motor=false;cx.notify()})))
 .child(btn("motor-mode","电机协议",self.want_motor).on_click(cx.listener(|s,_,_,cx|{s.want_motor=true;cx.notify()}))));
 }
 }else{
 if self.mode==1{fields.push(("电脑监听端口","local",self.settings.local.to_string()));}
 if self.mode==1{fields.push(("CAN 端口 · 0 关","can-port",self.settings.can_port.to_string()));}
 fields.push(("设备地址","host",self.settings.host.clone()));
 fields.push(if self.mode==1{("设备端口","remote",self.settings.remote.to_string())}else{("设备端口","tcp",self.settings.tcp_port.to_string())});
 }
 for (name,key,value) in fields{
 let model=self.input(key,&value,w,cx);
 panel=panel.child(row().gap_2().child(div().w(px(110.)).child(name)).child(div().flex_1().child(Input::new(&model))));
 }
 if !self.notice.is_empty(){panel=panel.child(div().text_sm().text_color(muted(dark)).child(self.notice.clone()))}
 panel=panel.child(btn("open","连接",true).on_click(cx.listener(|s,_,_,cx|s.connect_input(cx))));
 }
 div().absolute().inset_0().occlude().bg(rgba(0x10203845)).flex().items_center().justify_center().child(panel).into_any_element()
 }
 pub(super) fn tick(&mut self,cx:&mut Context<Self>)->u64{
 let now=Instant::now();
 let mut changed=false;
 if self.handshake.is_some_and(|t|t.elapsed()>=Duration::from_secs(3)){
     self.handshake=None;
     self.handshake_status="握手超时";
     self.log("未收到 PONG，请核对端口与纯透传设置");changed=true;
 }
 self.update_tick(cx);
 self.motor_tick(cx);
 if self.poll_mcp(cx){changed=true;}
 if self.terminal.periodic.is_some(){self.periodic_tick(cx)}
 if self.save_at.is_some_and(|t| t<=now){self.save()}
 if !self.notice.is_empty()&&self.notice_at.elapsed()>Duration::from_secs(6){self.notice.clear();changed=true;}
 for _ in 0..512{
 let Some(e)=self.link.poll() else{break};
 changed=true;
 match e {
 LinkEvent::Connected=>{
 self.inactive_scope.clear();self.inactive_values.clear();self.can_analyzer.clear();
 self.connected=true;self.connecting=false;self.rx=0;self.tx=0;self.clear_scope();
 if self.want_motor && self.serial_online(){self.enable_motor(true,cx)}
 if let Some(msg)=self.update.on_serial_connected(self.want_motor){self.log(msg)}
 self.log(self.connection_label());
 if std::mem::take(&mut self.verify_on_open){self.ping();}
 }
 LinkEvent::Pong=>{
 if let Some(start)=self.handshake.take(){
    self.handshake_status="握手通过";
    self.log(format!("UDP 握手通过 · 应用往返 {:.1} ms",start.elapsed().as_secs_f64()*1000.));
 }
 }
 LinkEvent::Disconnected(msg)=>{
 self.connected=false; self.disconnect();
 if let Some(err)=self.update.on_serial_disconnected(){self.log(err)}
 self.log(msg)
 }
 LinkEvent::Raw(bytes)=>{self.rx+=bytes.len() as u64;self.terminal.push("RX",&bytes);}
 LinkEvent::Line(line)=>{
  let parsed=self.motor.receive(&line);
  self.verify_ota_identity(cx);
  if self.motor.wave_active() {
   self.stream_stopped_at=None;
  }
  if is_stream_stop_receipt(&line, self.motor.wave_active()) {
   self.stream_active_until=None;
   self.stream_stopped_at=Some(now);
  }
  if let Some(values)=parsed && self.stream_active_until.is_none_or(|until|now>=until){
   self.link.record_motor(&values);
   self.sample(&values);
  }
 }
 LinkEvent::Samples(batch, captured_at)=>{
  if should_accept_samples(captured_at, self.stream_stopped_at) {
   self.stream_active_until=Some(captured_at+Duration::from_millis(600));
   if self.motor_mode && !batch.is_empty() {
    self.motor.note_wave_sample();
   }
   for values in batch{self.sample(&values)}
  }
 }
 LinkEvent::CanDatagram(bytes)=>{
  let (scope,values)=if self.settings.desk_layout==DeskLayout::Can {
   (&mut self.scope,&mut self.latest)
  }else{(&mut self.inactive_scope,&mut self.inactive_values)};
  for updates in self.can_analyzer.ingest_rcan(&bytes) {
   let max_ch = updates.iter().map(|(ch, _)| *ch).max().unwrap_or(0).min(31);
   if values.len() <= max_ch {
    values.resize(max_ch + 1, f32::NAN);
   }
   for (ch, val) in updates {
    if ch < 32 {
     values[ch] = val;
    }
   }
   self.link.record_can_sample(values);
   scope.push(values);
  }
 }
 LinkEvent::Log(msg)=>self.log(msg),
 LinkEvent::ReplayDone=>{self.replaying=false;self.paused=false;self.log("回放已结束")}
 LinkEvent::RecordingDone=>{self.recording=false;self.closing_csv=false;}
 }
 if now.elapsed()>Duration::from_millis(5){break}
 }
 if let Some(bench)=&self.bench && bench.start.elapsed()>Duration::from_secs(11) && !self.closing_csv{
 let report=serde_json::json!({"frames":self.scope.count(),"draws":bench.draws,"drops":self.link.drops()});
 let _=std::fs::write(bench.folder.join("stats.json"),report.to_string());
 cx.quit();
 }
 if changed{cx.notify()}
 if self.connected||self.replaying||self.update.busy(){16}else{65}
 }
 fn sample(&mut self,values:&[f32]){
 if self.settings.desk_layout==DeskLayout::Can && !self.replaying {
  self.inactive_scope.push(values);
  self.inactive_values.clear();
  self.inactive_values.extend_from_slice(values);
  return
 }
 self.scope.push(values);
 self.settings.count=self.settings.count.max(values.len().min(32));
 self.latest.clear();self.latest.extend_from_slice(values);
 }
 pub(super) fn clear_scope(&mut self){
 self.scope.clear();self.latest.clear();self.paused=false;self.scope.freeze(false);self.stream_active_until=None;self.stream_stopped_at=None;
 }
 pub(super) fn stop_csv(&mut self){
 self.link.stop_recording();self.closing_csv=true;self.recording=false
 }
 pub(super) fn record_csv(&mut self,cx:&mut Context<Self>){
 if self.recording{self.stop_csv();cx.notify();return}
 if self.replaying||self.closing_csv||self.dialog_open{return}
 self.dialog_open=true;
 let default_name=format!("Rotor-{}.csv",chrono::Local::now().format("%H%M%S"));
 let dir=std::env::current_dir().unwrap_or_else(|_|PathBuf::from("."));
 let rx=cx.prompt_for_new_path(&dir,Some(&default_name));
 cx.spawn(async move |weak,cx|{
  let file=rx.await.ok().and_then(|r|r.ok()).flatten();
  let _=weak.update(cx,|this,cx|{
   this.dialog_open=false;
   if let Some(mut path)=file{
    if path.extension().is_none(){path.set_extension("csv");}
    let names=this.channel_defs().into_iter().map(|c|c.name).collect::<Vec<_>>();
    let can=this.settings.desk_layout==DeskLayout::Can;
    match this.link.record_source(path,&names,can){
     Ok(())=>{this.recording=true;this.log("开始录制 CSV");}
     Err(e)=>this.log(format!("{e:#}")),
    }
   }
   cx.notify();
  });
 }).detach();
 }
 pub(super) fn replay_csv(&mut self,cx:&mut Context<Self>){
 if self.replaying{self.link.stop_replay();self.replaying=false;self.paused=false;cx.notify();return}
 if self.connected||self.connecting||self.recording{self.log("回放前请停止录制并断开设备");cx.notify();return}
 if self.dialog_open{return}
 self.dialog_open=true;
 let rx=cx.prompt_for_paths(PathPromptOptions{files:true,directories:false,multiple:false,prompt:Some("选择 CSV 回放文件".into())});
 cx.spawn(async move |weak,cx|{
  let file=rx.await.ok().and_then(|r|r.ok()).flatten().and_then(|v|v.into_iter().next());
  let _=weak.update(cx,|this,cx|{
   this.dialog_open=false;
   if let Some(path)=file{
    match this.link.replay(path){
     Ok(())=>{this.clear_scope();this.replaying=true;this.log("开始回放 CSV");}
     Err(e)=>this.log(format!("{e:#}")),
    }
   }
   cx.notify();
  });
 }).detach();
 }
 pub(super) fn poll_mcp(&mut self, cx: &mut Context<Self>) -> bool {
  let mut any = false;
  for _ in 0..16 {
   let item = self.mcp.as_ref().and_then(|m| m.try_recv());
   let Some((req, reply)) = item else { break };
   any = true;
   let resp = self.handle_mcp_request(req, cx);
   let _ = reply.send(resp);
  }
  any
 }
 fn handle_mcp_request(&mut self, req: crate::mcp::McpRequest, cx: &mut Context<Self>) -> serde_json::Value {
  use serde_json::json;
  let p = &req.params;
  match req.method.as_str() {
   "get_status" => {
    let (drops, miss) = self.link.drops();
    let layout = match self.settings.desk_layout {
     DeskLayout::Serial => "serial",
     DeskLayout::Can => "can",
    };
    let protocol = match self.settings.protocol {
     Protocol::Auto => "auto",
     Protocol::A55a => "a55a",
     Protocol::Txt => "txt",
    };
    json!({
     "ok": true,
     "connected": self.connected,
     "connecting": self.connecting,
     "connection": self.connection_label(),
     "handshake": self.handshake_status,
     "layout": layout,
     "protocol": protocol,
     "samples": self.scope.count(),
     "rx_bytes": self.rx,
     "tx_bytes": self.tx,
     "drops": drops,
     "missed_records": miss,
     "can_total_frames": self.can_analyzer.total_frames,
     "can_unique_ids": self.can_analyzer.summary.len(),
     "dbc_name": self.can_analyzer.dbc.as_ref().map(|d| d.source_name.clone()),
     "mcp_port": self.mcp.as_ref().map(|m| m.port()),
     "mcp_allow_tx": self.settings.mcp_allow_tx,
    })
   }
   "list_ports" => {
    self.scan_ports();
    json!({ "ok": true, "ports": self.ports })
   }
   "connect_serial" => {
    if self.connected || self.connecting || self.update.busy() {
     return json!({"ok": false, "error": "当前已有连接或升级正在进行，请先断开"});
    }
    let Some(port) = p["port"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
     return json!({"ok": false, "error": "缺少有效 port 参数，例如 COM7"});
    };
    let baud = p["baud"].as_u64().unwrap_or(self.settings.baud as u64) as u32;
    if baud == 0 {
     return json!({"ok": false, "error": "baud 必须大于 0"});
    }
    self.mode = 0;
    self.want_motor = false;
    self.settings.port = port.to_string();
    self.settings.baud = baud;
    self.dirty();
    self.open(Endpoint::Serial { port: port.to_string(), baud });
    cx.notify();
    json!({"ok": true, "port": port, "baud": baud})
   }
   "connect_udp" => {
    if self.connected || self.connecting || self.update.busy() {
     return json!({"ok": false, "error": "当前已有连接或升级正在进行，请先断开"});
    }
    let Some(host) = p["host"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
     return json!({"ok": false, "error": "缺少有效 host 参数，例如 192.168.137.11"});
    };
    let remote = p["remote_port"].as_u64().unwrap_or(1342) as u16;
    let local = p["local_port"].as_u64().unwrap_or(self.settings.local as u64) as u16;
    let can_port = p["can_port"].as_u64().unwrap_or(self.settings.can_port as u64) as u16;
    if remote == 0 || local == 0 {
     return json!({"ok": false, "error": "端口号必须大于 0"});
    }
    self.mode = 1;
    self.want_motor = false;
    self.settings.host = host.to_string();
    self.settings.remote = remote;
    self.settings.local = local;
    self.settings.can_port = can_port;
    self.dirty();
    self.open(Endpoint::Udp { local, host: host.to_string(), port: remote });
    cx.notify();
    json!({"ok": true, "host": host, "remote_port": remote, "local_port": local, "can_port": can_port})
   }
   "disconnect" => {
    self.disconnect();
    self.connect_dialog = false;
    self.log("MCP 已断开连接");
    cx.notify();
    json!({"ok": true})
   }
   "set_layout" => {
    let Some(raw) = p["layout"].as_str() else {
     return json!({"ok": false, "error": "缺少 layout 参数（serial 或 can）"});
    };
    let layout = match raw.to_ascii_lowercase().as_str() {
     "serial" => DeskLayout::Serial,
     "can" => DeskLayout::Can,
     _ => return json!({"ok": false, "error": "layout 仅支持 serial 或 can"}),
    };
    self.switch_desk_layout(layout);
    cx.notify();
    json!({"ok": true, "layout": raw})
   }
   "set_protocol" => {
    let Some(raw) = p["protocol"].as_str() else {
     return json!({"ok": false, "error": "缺少 protocol 参数（auto / a55a / txt）"});
    };
    let proto = match raw.to_ascii_lowercase().as_str() {
     "auto" => Protocol::Auto,
     "a55a" | "a5 5a" => Protocol::A55a,
     "txt" => Protocol::Txt,
     _ => return json!({"ok": false, "error": "protocol 仅支持 auto / a55a / txt"}),
    };
    self.settings.protocol = proto;
    self.link.set_protocol(proto);
    self.dirty();
    cx.notify();
    json!({"ok": true, "protocol": raw})
   }
   "get_channels" => {
    let count = self.settings.count.min(32);
    let mut channels = Vec::with_capacity(count);
    for i in 0..count {
     let name = self.settings.channels.get(i).map(|c| c.name.as_str()).unwrap_or("");
     let value = self.latest.get(i).copied().filter(|v| v.is_finite());
     channels.push(json!({"index": i, "name": name, "value": value}));
    }
    json!({"ok": true, "samples": self.scope.count(), "channels": channels})
   }
   "get_can_summary" => {
    let mut rows = Vec::with_capacity(self.can_analyzer.summary.len());
    for (&(bus, extended, id), row) in &self.can_analyzer.summary {
     let id_hex = if extended { format!("0x{:08X}", id) } else { format!("0x{:03X}", id) };
     let data_hex: Vec<String> = row.last_frame.data.iter().map(|b| format!("{b:02X}")).collect();
     let decoded = self.can_analyzer.decode_row_signals(&row.last_frame).map(|(msg_name, sigs)| {
      json!({
       "message": msg_name,
       "signals": sigs.into_iter().map(|(n, v, u)| json!({"name": n, "value": v, "unit": u})).collect::<Vec<_>>()
      })
     });
     rows.push(json!({
      "bus": bus,
      "id_hex": id_hex,
      "extended": extended,
      "fd": row.last_frame.fd,
      "brs": row.last_frame.brs,
      "dlc": row.last_frame.data.len(),
      "count": row.count,
      "freq_hz": (row.freq_hz * 10.0).round() / 10.0,
      "period_ms": (row.period_ms * 10.0).round() / 10.0,
      "data_hex": data_hex.join(" "),
      "decoded": decoded,
     }));
    }
    json!({
     "ok": true,
     "total_frames": self.can_analyzer.total_frames,
     "rows": rows,
    })
   }
   "import_dbc" => {
    let Some(path) = p["path"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
     return json!({"ok": false, "error": "缺少 DBC 文件路径 path"});
    };
    let Ok(bytes) = std::fs::read(path) else {
     return json!({"ok": false, "error": format!("无法读取 DBC 文件: {path}")});
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let name = std::path::Path::new(path)
     .file_name()
     .and_then(|n| n.to_str())
     .unwrap_or("custom.dbc")
     .to_string();
    let count = self.can_analyzer.load_dbc_str(name.clone(), &text);
    self.settings.dbc_path = path.to_string();
    self.dirty();
    self.log(format!("MCP 已导入 DBC {name}（{count} 条报文）"));
    cx.notify();
    json!({"ok": true, "name": name, "message_count": count})
   }
   "add_dbc_to_wave" => {
    if self.can_analyzer.dbc.is_none() {
     return json!({"ok": false, "error": "尚未导入 DBC 文件"});
    }
    let bus = p["bus"].as_u64().unwrap_or(0) as u8;
    let extended = p["extended"].as_bool().unwrap_or(false);
    let added = if let Some(id_hex) = p["id_hex"].as_str() {
     let clean = id_hex.trim().trim_start_matches("0x").trim_start_matches("0X");
     let Ok(id) = u32::from_str_radix(clean, 16) else {
      return json!({"ok": false, "error": format!("无效的十六进制 ID: {id_hex}")});
     };
     self.bind_dbc_id_to_wave(bus, extended, id)
    } else {
     let keys: Vec<(bool, u32)> = self
      .can_analyzer
      .dbc
      .as_ref()
      .map(|d| d.messages.keys().copied().collect())
      .unwrap_or_default();
     let mut total = 0usize;
     for (ext, id) in keys {
      total += self.bind_dbc_id_to_wave(bus, ext, id);
     }
     total
    };
    cx.notify();
    json!({"ok": true, "added_signals": added})
   }
   "clear_scope" => {
    self.clear_scope();
    self.log("MCP 已清空波形");
    cx.notify();
    json!({"ok": true})
   }
   "send_data" => {
    if !self.settings.mcp_allow_tx {
     return json!({"ok": false, "error": "已在设置中禁止 MCP 发送指令，请先在 Rotor 设置页开启「允许发送指令」"});
    }
    if !self.connected {
     return json!({"ok": false, "error": "设备尚未连接"});
    }
    let Some(text) = p["text"].as_str() else {
     return json!({"ok": false, "error": "缺少 text 参数"});
    };
    let hex = p["hex"].as_bool().unwrap_or(false);
    let ending = p["ending"].as_str().unwrap_or("LF");
    let bytes = match crate::terminal::encode(text, hex, ending) {
     Ok(v) => v,
     Err(e) => return json!({"ok": false, "error": e}),
    };
    let len = bytes.len();
    let ok = self.send_bytes(bytes);
    cx.notify();
    json!({"ok": ok, "sent_bytes": if ok { len } else { 0 }})
   }
   other => json!({"ok": false, "error": format!("未知 MCP 方法: {other}")}),
  }
 }
}

fn is_stream_stop_receipt(line: &str, motor_wave: bool) -> bool {
    line.contains("WAVE_STOPPED")
        || line.contains("MONITOR_STOPPED")
        || (!motor_wave && (line.contains("STOP_WAVE") || line.contains("STOP_FOC")))
}

fn should_accept_samples(captured_at: Instant, stream_stopped_at: Option<Instant>) -> bool {
    stream_stopped_at.is_none_or(|stopped| captured_at > stopped)
}

#[cfg(test)]
mod tests {
    use super::{is_stream_stop_receipt, should_accept_samples};
    use std::time::{Duration, Instant};

    #[test]
    fn stop_receipt_blocks_stale_queued_samples_and_allows_status() {
        let t0 = Instant::now();
        let stop_time = t0 + Duration::from_millis(20);
        let stale_sample_time = t0 + Duration::from_millis(10);
        let fresh_sample_time = t0 + Duration::from_millis(40);

        assert!(is_stream_stop_receipt("OK:WAVE_STOPPED", false));
        assert!(is_stream_stop_receipt("OK:MONITOR_STOPPED", false));
        assert!(is_stream_stop_receipt("STOP_WAVE", false));
        assert!(!is_stream_stop_receipt("STATUS:...", false));

        assert!(!should_accept_samples(stale_sample_time, Some(stop_time)));
        assert!(!should_accept_samples(stop_time, Some(stop_time)));
        assert!(should_accept_samples(fresh_sample_time, Some(stop_time)));
        assert!(should_accept_samples(stale_sample_time, None));
    }
}
