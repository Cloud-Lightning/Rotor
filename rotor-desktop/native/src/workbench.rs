use super::*;

const PALETTE_PRESETS: [u32; 24] = [
 0x2675ee, 0x0ea5e9, 0x00aa8c, 0x10b981, 0x84cc16, 0xeeaa2e, 0xf47d46, 0xef4444,
 0xec4899, 0x9064ef, 0x6366f1, 0x14b8a6, 0x3b82f6, 0x06b6d4, 0x22c55e, 0xeab308,
 0xf97316, 0xd946ef, 0xda517a, 0x8b5cf6, 0x6275ac, 0xb57345, 0x94a3b8, 0xf8fafc,
];

pub(crate) fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
 ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub(crate) fn parse_hex_color(raw: &str) -> Option<u32> {
 let hex = raw.trim().trim_start_matches('#');
 if hex.len() == 6 { u32::from_str_radix(hex, 16).ok() } else { None }
}

pub(crate) fn rgb_to_hsv(code: u32) -> (f32, f32, f32) {
 let r = ((code >> 16) & 0xff) as f32 / 255.;
 let g = ((code >> 8) & 0xff) as f32 / 255.;
 let b = (code & 0xff) as f32 / 255.;
 let max = r.max(g).max(b);
 let min = r.min(g).min(b);
 let d = max - min;
 let h = if d < 1e-6 {
  0.
 } else if (max - r).abs() < 1e-6 {
  60. * (((g - b) / d).rem_euclid(6.))
 } else if (max - g).abs() < 1e-6 {
  60. * ((b - r) / d + 2.)
 } else {
  60. * ((r - g) / d + 4.)
 };
 let s = if max < 1e-6 { 0. } else { d / max };
 (h, s, max)
}

pub(crate) fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
 let h = h.rem_euclid(360.);
 let s = s.clamp(0., 1.);
 let v = v.clamp(0., 1.);
 let c = v * s;
 let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
 let m = v - c;
 let (r1, g1, b1) = if h < 60. { (c, x, 0.) }
  else if h < 120. { (x, c, 0.) }
  else if h < 180. { (0., c, x) }
  else if h < 240. { (0., x, c) }
  else if h < 300. { (x, 0., c) }
  else { (c, 0., x) };
 pack_rgb(
  ((r1 + m) * 255.).round().clamp(0., 255.) as u8,
  ((g1 + m) * 255.).round().clamp(0., 255.) as u8,
  ((b1 + m) * 255.).round().clamp(0., 255.) as u8,
 )
}

#[derive(Clone,Copy)]
pub(super) enum Resize {
 Side(f32), Console(f32), Tile{index:usize,x:f32,y:f32}, MoveTile{index:usize,dx:f32,dy:f32}
}

#[derive(Clone,Copy)]
enum Drag {Move(usize), Channel(usize), New(bool)}
impl Render for Drag{
 fn render(&mut self,_:&mut Window,_:&mut Context<Self>)->impl IntoElement{
 let label=match self{Self::Channel(i)=>format!("通道 {}",*i+1),Self::Move(i)=>format!("组件 {}",*i+1),Self::New(true)=>"数值表".into(),Self::New(false)=>"波形图".into()};
 row().px_3().py_1().rounded_lg().bg(accent()).text_color(rgb(0xffffff)).child(label)
 }
}
impl Rotor {
 pub(super) fn channel_defs(&self)->Vec<Channel>{
 let mut list=self.settings.channels[..self.settings.count].to_vec();
 if self.motor_mode{
 for (i,name) in ["Ia","Ib","Ic","速度","母线电压","转矩","位置","温度","编码器"].iter().enumerate(){
 if let Some(c)=list.get_mut(i) && c.name==format!("CH{}",i+1){c.name=(*name).into()}
 }}
 list
 }
 fn active_tiles(&self)->&[Tile]{
  match self.settings.desk_layout{
   DeskLayout::Serial=>&self.settings.tiles,
   DeskLayout::Can=>&self.settings.can_tiles,
  }
 }
 pub(super) fn active_tiles_mut(&mut self)->&mut Vec<Tile>{
  match self.settings.desk_layout{
   DeskLayout::Serial=>&mut self.settings.tiles,
   DeskLayout::Can=>&mut self.settings.can_tiles,
  }
 }
 pub(super) fn switch_desk_layout(&mut self,layout:DeskLayout){
  if self.settings.desk_layout!=layout{
   if self.replaying { self.log("请先停止回放"); return; }
   self.scope.freeze(false);
   self.paused=false;
   std::mem::swap(&mut self.scope,&mut self.inactive_scope);
   std::mem::swap(&mut self.latest,&mut self.inactive_values);
   self.settings.desk_layout=layout;
   self.focus=None;
   self.selected=0;
   self.dirty();
  }
 }
 fn insert(&mut self,at:usize,table:bool,mask:u32){
  self.insert_kind(at,if table{TileKind::Values}else{TileKind::Wave},mask);
 }
 fn insert_kind(&mut self,at:usize,kind:TileKind,mask:u32){
  if self.active_tiles().len()>=6 {self.log("最多放置六个组件");return}
  let at=at.min(self.active_tiles().len());self.active_tiles_mut().insert(at,Tile::new_kind(kind,mask));
  self.selected=at;self.focus=None;self.dirty()
 }
 fn chart_tile_index(&self) -> usize {
  let active = self.active_tiles();
  if active.get(self.selected).is_some_and(|t| t.kind() != TileKind::CanTable) {
   return self.selected;
  }
  active.iter().position(|t| t.kind() == TileKind::Wave)
   .or_else(|| active.iter().position(|t| t.kind() == TileKind::Values))
   .unwrap_or(self.selected)
 }

 fn bind(&mut self,i:usize,toggle:bool){
 let bit=1u32<<i;
 let sel=self.chart_tile_index();
 if let Some(tile)=self.active_tiles_mut().get_mut(sel){
 if toggle{tile.mask^=bit}else{tile.mask|=bit}
 self.dirty()
 }else{self.insert(0,false,bit)}
 }
 fn drop_tile(&mut self,at:usize,drag:Drag){
 match drag{
 Drag::New(table)=>self.insert(at+1,table,7),
 Drag::Move(from) if from<self.active_tiles().len() && at<self.active_tiles().len()=>{
 let tile=self.active_tiles_mut().remove(from);self.active_tiles_mut().insert(at,tile);self.selected=at;self.focus=None;self.dirty();
 }
 Drag::Channel(i)=>{self.selected=at;self.bind(i,false);}
 _=>{}
 }
 }
 fn remove(&mut self,index:usize){
 self.active_tiles_mut().remove(index);self.focus=None;
 self.selected=index.min(self.active_tiles().len().saturating_sub(1));self.dirty()
 }
 fn focus_tile(&mut self,i:usize){
 self.selected=i;self.focus=if self.focus==Some(i){None}else{Some(i)};
 }
 fn edit_signal(&mut self,i:usize,w:&mut Window,cx:&mut Context<Self>){
 let defs=self.channel_defs();
 let Some(signal)=defs.get(i).cloned() else{return};
 self.set_value("signal-name",&signal.name,w,cx);
 self.set_value("signal-color",&format!("#{:06X}",signal.color),w,cx);
 self.edit_channel=Some(i);cx.notify()
 }
 fn apply_live_color(&mut self,i:usize,code:u32,w:&mut Window,cx:&mut Context<Self>){
 let code=code&0xffffff;
 self.set_value("signal-color",&format!("#{code:06X}"),w,cx);
 if let Some(ch)=self.settings.channels.get_mut(i){ch.color=code;self.dirty();}
 cx.notify()
 }
 fn palette(&mut self,i:usize,w:&mut Window,cx:&mut Context<Self>)->Div{
 let dark=self.settings.dark;
 let name=self.input("signal-name","",w,cx);
 let color=self.input("signal-color","",w,cx);
 let current=parse_hex_color(&self.value("signal-color",cx))
  .or_else(||self.settings.channels.get(i).map(|c|c.color))
  .unwrap_or(0x2675ee);
 let (hue,sat,val)=rgb_to_hsv(current);
 let r_cur=((current>>16)&0xff) as u8;
 let g_cur=((current>>8)&0xff) as u8;
 let b_cur=(current&0xff) as u8;

 let mut hue_bar=row().h(px(18.)).w_full().rounded_full().overflow_hidden().border_1().border_color(rim_color(dark));
 for step in 0usize..24{
  let h=step as f32*15.;
  let c=hsv_to_rgb(h,1.,1.);
  let active=(hue-h).abs()<8. || (hue-h-360.).abs()<8.;
  hue_bar=hue_bar.child(div().id(("hue",step)).flex_1().h_full().bg(rgb(c)).cursor_pointer()
   .when(active,|d|d.border_1().border_color(rgb(0xffffff)))
   .on_click(cx.listener(move|s,_,w,cx|{
    let next=hsv_to_rgb(h,sat.max(0.25),val.max(0.35));
    s.apply_live_color(i,next,w,cx);
   })));
 }

 let mut sat_bar=row().h(px(14.)).flex_1().rounded_full().overflow_hidden().border_1().border_color(rim_color(dark));
 let mut val_bar=row().h(px(14.)).flex_1().rounded_full().overflow_hidden().border_1().border_color(rim_color(dark));
 for step in 0usize..12{
  let f=step as f32/11.;
  let sc=hsv_to_rgb(hue,f,val.max(0.30));
  let vc=hsv_to_rgb(hue,sat,0.12+f*0.88);
  sat_bar=sat_bar.child(div().id(("sat",step)).flex_1().h_full().bg(rgb(sc)).cursor_pointer()
   .when((sat-f).abs()<0.05,|d|d.border_1().border_color(rgb(0xffffff)))
   .on_click(cx.listener(move|s,_,w,cx|{s.apply_live_color(i,sc,w,cx);})));
  val_bar=val_bar.child(div().id(("val",step)).flex_1().h_full().bg(rgb(vc)).cursor_pointer()
   .when((val-(0.12+f*0.88)).abs()<0.05,|d|d.border_1().border_color(rgb(0xffffff)))
   .on_click(cx.listener(move|s,_,w,cx|{s.apply_live_color(i,vc,w,cx);})));
 }

 let mut rgb_rows=col().gap_1();
 for (ch_idx,label_ch,cur_val) in [(0usize,"R",r_cur),(1usize,"G",g_cur),(2usize,"B",b_cur)]{
  let mut strip=row().h(px(12.)).flex_1().rounded_full().overflow_hidden().border_1().border_color(rim_color(dark));
  for step in 0usize..12{
   let v=(step*255/11) as u8;
   let c=match ch_idx{0=>pack_rgb(v,g_cur,b_cur),1=>pack_rgb(r_cur,v,b_cur),_=>pack_rgb(r_cur,g_cur,v)};
   strip=strip.child(div().id(("rgb-step",ch_idx*16+step)).flex_1().h_full().bg(rgb(c)).cursor_pointer()
    .when((cur_val as i32 - v as i32).abs()<=12,|d|d.border_1().border_color(rgb(0xffffff)))
    .on_click(cx.listener(move|s,_,w,cx|{s.apply_live_color(i,c,w,cx);})));
  }
  let dec_c=match ch_idx{0=>pack_rgb(cur_val.saturating_sub(8),g_cur,b_cur),1=>pack_rgb(r_cur,cur_val.saturating_sub(8),b_cur),_=>pack_rgb(r_cur,g_cur,cur_val.saturating_sub(8))};
  let inc_c=match ch_idx{0=>pack_rgb(cur_val.saturating_add(8),g_cur,b_cur),1=>pack_rgb(r_cur,cur_val.saturating_add(8),b_cur),_=>pack_rgb(r_cur,g_cur,cur_val.saturating_add(8))};
  rgb_rows=rgb_rows.child(row().gap_1().text_size(px(11.))
   .child(div().w(px(14.)).text_color(muted(dark)).child(label_ch))
   .child(tool(("rgb-dec",ch_idx),"minus","减小").on_click(cx.listener(move|s,_,w,cx|s.apply_live_color(i,dec_c,w,cx))))
   .child(strip)
   .child(tool(("rgb-inc",ch_idx),"plus","增大").on_click(cx.listener(move|s,_,w,cx|s.apply_live_color(i,inc_c,w,cx))))
   .child(div().w(px(26.)).text_right().font_family("Consolas").child(cur_val.to_string())));
 }

 let mut dots=row().gap(px(6.)).flex_wrap();
 for (index,code) in PALETTE_PRESETS.into_iter().enumerate(){
  let active=current==code;
  dots=dots.child(div().id(("swatch",index)).size(px(20.)).rounded_full().bg(rgb(code)).cursor_pointer()
   .border_2().border_color(if active{Hsla::from(rgb(0xffffff))}else{rim_color(dark)})
   .on_click(cx.listener(move|s,_,w,cx|s.apply_live_color(i,code,w,cx))));
 }

 col().gap_2().p_3().rounded(px(14.)).border_1().border_color(rim_color(dark))
 .bg(glass_float(dark, self.settings.opacity)).shadow_md()
 .child(row().gap_2()
  .child(div().size(px(26.)).rounded_full().bg(rgb(current)).border_2().border_color(rgb(0xffffff)).shadow_sm())
  .child(div().flex_1().child(Input::new(&name)))
  .child(div().w(px(86.)).child(Input::new(&color))))
 .child(col().gap_1().child(div().text_size(px(11.)).text_color(muted(dark)).child("色相")).child(hue_bar))
 .child(row().gap_2().text_size(px(11.)).child(div().w(px(36.)).text_color(muted(dark)).child("饱和度")).child(sat_bar))
 .child(row().gap_2().text_size(px(11.)).child(div().w(px(36.)).text_color(muted(dark)).child("明度")).child(val_bar))
 .child(rgb_rows)
 .child(dots)
 .child(row().justify_end().gap_2().pt_1()
  .child(btn("cancel-color","关闭",false).on_click(cx.listener(|s,_,_,cx|{s.edit_channel=None;cx.notify()})))
  .child(btn("apply-color","完成",true).on_click(cx.listener(move|s,_,_,cx|{
   let name=s.value("signal-name",cx);
   let code=s.value("signal-color",cx);
   if let Some(color)=parse_hex_color(&code) && !name.trim().is_empty(){
    if let Some(ch)=s.settings.channels.get_mut(i){
     *ch=Channel{name:name.trim().chars().take(32).collect(),color};
    }
    s.edit_channel=None;s.dirty();
   }else{s.log("请输入有效通道名或选择调色板颜色")}
   cx.notify()
  }))))
 }
 fn remove_channel(&mut self, idx: usize) {
  if self.settings.count <= 1 || idx >= self.settings.count || idx >= self.settings.channels.len() {
   return;
  }
  self.settings.channels.remove(idx);
  self.settings.channels.push(crate::settings::Channel::new(self.settings.channels.len()));
  self.settings.count -= 1;
  let shift_mask = |mask: &mut u32| {
   let low = if idx == 0 { 0 } else { *mask & ((1u32 << idx) - 1) };
   let high = if idx >= 31 { 0 } else { (*mask >> (idx + 1)) << idx };
   *mask = low | high;
  };
  for t in &mut self.settings.tiles { shift_mask(&mut t.mask); }
  for t in &mut self.settings.can_tiles { shift_mask(&mut t.mask); }
  self.can_analyzer.signals.retain(|s| s.channel != idx);
  for s in &mut self.can_analyzer.signals {
   if s.channel > idx { s.channel -= 1; }
  }
  if idx < self.latest.len() { self.latest.remove(idx); }
  self.edit_channel = match self.edit_channel {
   Some(e) if e == idx => None,
   Some(e) if e > idx => Some(e - 1),
   other => other,
  };
  self.clear_scope();
  self.dirty();
 }

 fn reset_channels(&mut self) {
  self.can_analyzer.signals.clear();
  self.settings.channels = (0..32).map(crate::settings::Channel::new).collect();
  self.settings.count = 3;
  for t in &mut self.settings.can_tiles {
   if t.kind() == TileKind::Wave { t.mask = 0; }
  }
  self.latest.clear();
  self.edit_channel = None;
  self.clear_scope();
  self.dirty();
 }

 pub(super) fn alloc_can_channel(&self, bus: u8, extended: bool, id: u32, start_bit: Option<u16>, byte_offset: u8, bit_len: u8) -> Option<usize> {
  if let Some(existing) = self.can_analyzer.signals.iter().find(|s| {
   s.bus == bus && s.extended == extended && s.id == id
    && s.start_bit == start_bit && s.byte_offset == byte_offset && s.bit_len == bit_len
  }) {
   return Some(existing.channel);
  }
  (0..32).find(|c| !self.can_analyzer.signals.iter().any(|s| s.channel == *c))
 }

 fn channels(&mut self,w:&mut Window,cx:&mut Context<Self>)->AnyElement{
 let dark=self.settings.dark;
 let mut widgets=row().gap_2();
 for (i,(table,label,symbol)) in [(false,"波形图","chart-spline"),(true,"数值表","table-2")].into_iter().enumerate(){
 widgets=widgets.child(row().id(("add-widget",i)).flex_1().h(px(42.)).min_w_0().justify_center().gap_2().rounded_lg().bg(accent().opacity(0.07)).text_color(accent()).cursor_pointer()
 .hover(|s|s.bg(accent().opacity(0.13))).child(icon(symbol)).child(label)
 .on_click(cx.listener(move|s,_,_,cx|{let len=s.active_tiles().len();s.insert(len,table,7);cx.notify()}))
 .on_drag(Drag::New(table),|d,_,_,cx|cx.new(|_|*d)));
 }
 let mask=self.active_tiles().get(self.chart_tile_index()).map_or(0,|t|t.mask);
 let mut list=col().id("channel-list").overflow_y_scroll().min_h_0().flex_1().gap_1();
 for (i,ch) in self.channel_defs().iter().enumerate(){
 let shown=mask&(1<<i)!=0;
 let value=self.latest.get(i).map(|v|format!("{:.precision$}",v,precision=self.settings.decimals)).unwrap_or("—".into());
 list=list.child(row().id(("signal",i)).h(px(38.)).flex_shrink_0().rounded_lg().gap_2().px_1()
 .hover(|s|s.bg(accent().opacity(0.05)))
 .child(div().id(("channel-drag",i)).cursor(CursorStyle::OpenHand).text_color(muted(dark)).child(icon("grip-vertical").size(px(14.))).on_drag(Drag::Channel(i),|d,_,_,cx|cx.new(|_|*d)))
 .child(row().id(("toggle",i)).size(px(18.)).justify_center().rounded(px(6.)).border_1().border_color(rgb(ch.color)).text_color(rgb(0xffffff)).cursor_pointer()
 .when(shown,|s|s.bg(rgb(ch.color)).child(icon("check").size(px(14.))))
 .on_click(cx.listener(move|s,_,_,cx|{s.bind(i,true);cx.notify()})))
 .child(div().id(("rename",i)).cursor_pointer().flex_1().whitespace_nowrap().overflow_hidden().text_ellipsis().child(ch.name.clone()).on_click(cx.listener(move|s,_,w,cx|s.edit_signal(i,w,cx))))
 .child(div().text_sm().font_family("Consolas").child(value))
 .child(tool(("edit",i),"ellipsis","名称和颜色").on_click(cx.listener(move|s,_,w,cx|s.edit_signal(i,w,cx))))
 .when(self.settings.count > 1, |r| r.child(tool(("del-ch",i),"x","删除通道").on_click(cx.listener(move|s,_,_,cx|{s.remove_channel(i);cx.notify()})))));
 if self.edit_channel==Some(i){list=list.child(self.palette(i,w,cx))}
 }
 let mut footer=col().gap_2();
 for (i,name) in ["线宽","小数位"].into_iter().enumerate(){
 let label=if i==0{format!("{:.2} px",self.settings.line_width)}else{self.settings.decimals.to_string()};
 let adjust=move|s:&mut Rotor,d:i32|{
 if i==0{s.settings.line_width=(s.settings.line_width+d as f32*0.25).clamp(0.5,4.)}
 else{s.settings.decimals=(s.settings.decimals as i32+d).clamp(0,7) as usize}
 s.dirty()
 };
 footer=footer.child(row().gap_2().child(div().flex_1().child(name))
 .child(tool(("less",i),"minus","减小").on_click(cx.listener(move|s,_,_,cx|{adjust(s,-1);cx.notify()})))
 .child(div().w(px(62.)).text_center().child(label))
 .child(tool(("more",i),"plus","增大").on_click(cx.listener(move|s,_,_,cx|{adjust(s,1);cx.notify()}))));
 }
 col().flex_1().min_h_0().gap_3().px_4().pb_4().child(row().justify_between().child("组件").child(div().text_color(muted(dark)).text_sm().child(format!("{} / 6",self.active_tiles().len())))).child(widgets)
 .child(row().gap_1().child(div().flex_1().child("通道"))
 .child(tool("all","eye","全部显示").on_click(cx.listener(|s,_,_,cx|{
 let count=s.settings.count;
 let sel=s.chart_tile_index();
 if let Some(t)=s.active_tiles_mut().get_mut(sel){t.mask=u32::MAX>>(32-count);s.dirty()}cx.notify()
 })))
 .child(tool("none","eye-off","全部隐藏").on_click(cx.listener(|s,_,_,cx|{
 let sel=s.chart_tile_index();
 if let Some(t)=s.active_tiles_mut().get_mut(sel){t.mask=0;s.dirty()}cx.notify()
 })))
 .child(tool("add-ch","plus","添加通道").on_click(cx.listener(|s,_,_,cx|{
 if s.settings.count<32{let i=s.settings.count;s.settings.count+=1;s.bind(i,false)}else{s.log("最多支持 32 路通道")}cx.notify()
 })))
 .child(tool("reset-ch","trash","清空并重置通道").on_click(cx.listener(|s,_,_,cx|{s.reset_channels();s.log("已清空并重置通道");cx.notify()}))))
 .child(list).child(footer).into_any_element()
 }
 pub(super) fn bind_dbc_id_to_wave(&mut self, bus: u8, extended: bool, id: u32) -> usize {
  let Some(msg) = self.can_analyzer.dbc.as_ref().and_then(|d| d.messages.get(&(extended, id))).cloned() else {
   return 0;
  };
  let mut added = 0usize;
  let id_tag = if extended { format!("0x{:08X}", id) } else { format!("0x{:03X}", id) };
  for sig in msg.signals {
   let byte_offset = (sig.start_bit / 8) as u8;
   let Some(ch) = self.alloc_can_channel(bus, extended, id, Some(sig.start_bit), byte_offset, sig.bit_len) else { break; };
   let label = if sig.unit.is_empty() {
    format!("{id_tag} · {}", sig.name)
   } else {
    format!("{id_tag} · {} ({})", sig.name, sig.unit)
   };
   let spec = can_analyzer::CanSignalSpec {
    name: label.clone(),
    bus,
    id,
    extended,
    byte_offset,
    sample_type: can_analyzer::CanSampleType::U16,
    big_endian: sig.big_endian,
    scale: sig.scale,
    offset: sig.offset,
    unit: sig.unit.clone(),
    channel: ch,
    start_bit: Some(sig.start_bit),
    bit_len: sig.bit_len,
    signed: sig.signed,
    is_float: sig.is_float,
   };
   if let Some(c) = self.settings.channels.get_mut(ch) {
    c.name = label;
   }
   self.settings.count = self.settings.count.max(ch + 1);
   self.can_analyzer.add_signal(spec);
   if let Some(tile) = self.active_tiles_mut().iter_mut().find(|t| t.kind() == TileKind::Wave) {
    tile.mask |= 1u32 << ch;
   }
   added += 1;
  }
  self.log(format!("已将 {} 的 {} 个信号加入波形", msg.name, added));
  self.dirty();
  added
 }
 fn toolbar(&self,cx:&mut Context<Self>)->Div{
 let dark=self.settings.dark;
 let mut bar=row().relative().h(px(40.)).flex_shrink_0().px_3().gap_1().rounded_full()
 .border_1().border_color(rim_color(dark)).bg(glass_float(dark, self.settings.opacity)).shadow_md().overflow_hidden();
 if !self.console_full{
 let is_can = self.settings.desk_layout == DeskLayout::Can;
 let protocol=match self.settings.protocol{Protocol::Auto=>"自动识别",Protocol::A55a=>"A5 5A",Protocol::Txt=>"TXT"};
 bar=bar
 .child(btn("layout-serial","串口调试",!is_can).on_click(cx.listener(|s,_,_,cx|{s.switch_desk_layout(DeskLayout::Serial);cx.notify()})))
 .child(btn("layout-can","CAN 分析",is_can).on_click(cx.listener(|s,_,_,cx|{s.switch_desk_layout(DeskLayout::Can);cx.notify()})))
 .child(btn("protocol",if self.motor_mode{"电机协议"}else{protocol},self.open_menu==Some(DropdownMenu::Protocol)).child(icon("chevron-down").size(px(13.))).tooltip("选择波形协议").on_click(cx.listener(|s,_,_,cx|{
 if s.motor_mode{return}
 s.open_menu=if s.open_menu==Some(DropdownMenu::Protocol){None}else{Some(DropdownMenu::Protocol)};
 cx.notify()
 })))
 .child(btn("record",if self.closing_csv{"保存中"}else if self.recording{"停止录制"}else{"录制"},self.recording).child(icon(if self.recording{"square"}else{"circle"}).size(px(14.))).on_click(cx.listener(|s,_,_,cx|s.record_csv(cx))))
 .child(tool("playfile",if self.replaying{"square"}else{"folder-open"},"打开或停止 CSV 回放").on_click(cx.listener(|s,_,_,cx|s.replay_csv(cx))))
 .child(tool("pause",if self.paused{"play"}else{"pause"},"暂停或继续显示").on_click(cx.listener(|s,_,_,cx|{
 s.paused=!s.paused;if s.replaying{s.link.pause_replay(s.paused)}else{s.scope.freeze(s.paused)}cx.notify()
 })))
 .child(tool("view-reset","rotate-ccw","恢复缩放").on_click(cx.listener(|s,_,_,cx|{s.scope.reset_view();cx.notify()})))
 .child(tool("clear-scope","trash","清空波形").on_click(cx.listener(|s,_,_,cx|{s.clear_scope();if s.replaying{s.link.pause_replay(false)}cx.notify()})))
 .child(btn("quick-wave","波形",false).child(icon("plus")).tooltip("添加波形图到画布").on_click(cx.listener(|s,_,_,cx|{let len=s.active_tiles().len();s.insert(len,false,7);cx.notify()})))
 .child(btn("quick-table","数值",false).child(icon("plus")).tooltip("添加数值表到画布").on_click(cx.listener(|s,_,_,cx|{let len=s.active_tiles().len();s.insert(len,true,7);cx.notify()})))
 .child(btn("quick-can","CAN表",false).child(icon("plus")).tooltip("添加 CAN 报文表到画布").on_click(cx.listener(|s,_,_,cx|{let len=s.active_tiles().len();s.insert_kind(len,TileKind::CanTable,0);cx.notify()})));
 }
 bar.child(div().flex_1()).child(tool("show-term","panel-bottom","收发区").on_click(cx.listener(|s,_,_,cx|{
 s.console_hidden=!s.console_hidden;s.console_full=false;if s.console_hidden{s.terminal.periodic=None}
 s.settings.console_hidden=s.console_hidden;s.dirty();cx.notify()
 }))).child(tool("show-sidebar","panel-right","工具面板").on_click(cx.listener(|s,_,_,cx|{
 s.side_hidden=!s.side_hidden;s.settings.side_hidden=s.side_hidden;s.dirty();cx.notify()
 })))
 }
 pub(crate) fn layout_tiles(tiles:&[Tile], width:f32, height:f32)->Vec<(f32,f32,f32,f32,bool)>{
  let count=tiles.len();
  let gap=10.;
  let cols=if width>=700. && count>1{2}else{1};
  let rows=count.div_ceil(cols).max(1);
  let def_w=if cols==2{(width-gap)*0.5}else{width};
  let def_h=if rows==1{height}else{((height-gap*(rows as f32-1.))/rows as f32).max(200.)};
  let mut out=Vec::with_capacity(count);
  let mut cur_x=0.0_f32;
  let mut cur_y=0.0_f32;
  let mut row_max_h=0.0_f32;
  for (i,tile) in tiles.iter().enumerate(){
   let auto_x=tile.x<0.;
   let auto_y=tile.y<0.;
   let tw=if tile.width>1.{tile.width}else if tile.width>0.{tile.width*width}else{def_w};
   let th=if tile.height>0.{tile.height}else{def_h};
   let tw=tw.clamp(240.,width.max(240.));
   let th=th.clamp(160.,height.max(def_h).max(160.));
   if auto_x && auto_y {
    if cur_x>0. && cur_x+tw>width+0.5 {
     cur_y+=row_max_h+gap;
     cur_x=0.;
     row_max_h=0.;
    }
    let tx=cur_x;
    let ty=cur_y;
    out.push((tx,ty,tw,th,true));
    cur_x+=tw+gap;
    row_max_h=row_max_h.max(th);
    if cols==1 || cur_x+240.>width+0.5 {
     cur_y+=row_max_h+gap;
     cur_x=0.;
     row_max_h=0.;
    }
   } else {
    let (tx,ty,ew,eh,_)=Self::tile_rect(i,count,tile,width,height);
    out.push((tx,ty,ew,eh,false));
   }
  }
  out
 }
 fn tile_rect(i:usize, count:usize, tile:&Tile, width:f32, height:f32)->(f32,f32,f32,f32,bool){
  let gap=10.;
  let cols=if width>=700. && count>1{2}else{1};
  let rows=count.div_ceil(cols).max(1);
  let def_w=if cols==2{(width-gap)*0.5}else{width};
  let def_h=if rows==1{height}else{((height-gap*(rows as f32-1.))/rows as f32).max(200.)};
  let col_i=i%cols;
  let row_i=i/cols;
  let auto_x=tile.x<0.;
  let auto_y=tile.y<0.;
  let tx=if !auto_x{tile.x}else{col_i as f32*(def_w+gap)};
  let ty=if !auto_y{tile.y}else{row_i as f32*(def_h+gap)};
  let tw=if tile.width>1.{tile.width}else if tile.width>0.{tile.width*width}else{def_w};
  let th=if tile.height>0.{tile.height}else{def_h};
  let tw=tw.clamp(240.,width.max(240.));
  let th=th.clamp(160.,(height.max(def_h)).max(160.));
  (tx.clamp(0.,(width-tw).max(0.)), ty.max(0.), tw, th, auto_x && auto_y)
 }
 pub(crate) fn auto_canvas_height(count:usize, width:f32, height:f32)->f32{
  if count<=1{return height;}
  let gap=10.;
  let cols=if width>=700.{2}else{1};
  let rows=count.div_ceil(cols).max(1);
  if rows<=1{return height;}
  let def_h=((height-gap*(rows as f32-1.))/rows as f32).max(200.);
  (rows as f32*def_h+(rows as f32-1.)*gap).max(height)
 }
 fn can_table_view(&self, dark: bool, cx: &mut Context<Self>) -> AnyElement {
  let ca = &self.can_analyzer;
  let dbc_label = ca.dbc.as_ref().map(|d| format!("{} ({})", d.source_name, d.messages.len()));
  let header = row().gap_1().px_2().py_1().items_center().flex_wrap().text_size(px(11.))
   .child(btn("can-view-mode", if ca.summary_view { "按 ID 汇总" } else { "时间流水" }, false).small()
    .on_click(cx.listener(|s, _, _, cx| { s.can_analyzer.summary_view = !s.can_analyzer.summary_view; cx.notify(); })))
   .child(btn("can-freeze", if ca.frozen { "继续" } else { "冻结" }, ca.frozen).small()
    .on_click(cx.listener(|s, _, _, cx| { s.can_analyzer.frozen = !s.can_analyzer.frozen; cx.notify(); })))
   .child(btn("can-clear", "清空", false).small()
    .on_click(cx.listener(|s, _, _, cx| { s.can_analyzer.clear(); cx.notify(); })))
   .child(btn("can-import-dbc", "导入 DBC", false).small().tooltip("导入标准 .dbc 协议描述文件")
    .on_click(cx.listener(|s, _, _, cx| {
     if s.dialog_open { return; }
     s.dialog_open = true;
     let rx = cx.prompt_for_paths(PathPromptOptions {
      files: true,
      directories: false,
      multiple: false,
      prompt: Some("选择 CAN DBC 文件 (.dbc)".into()),
     });
     cx.spawn(async move |weak, cx| {
      let file = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
      let _ = weak.update(cx, |this, cx| {
       this.dialog_open = false;
       if let Some(path) = file {
        match std::fs::read(&path) {
         Ok(bytes) => {
          let text = String::from_utf8_lossy(&bytes).into_owned();
          let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("custom.dbc").to_string();
          let n = this.can_analyzer.load_dbc_str(name.clone(), &text);
          this.settings.dbc_path = path.display().to_string();
          this.save();
          this.log(format!("已导入 DBC {name}: {n} 条报文"));
         }
         Err(e) => this.log(format!("读取 DBC 失败: {e}")),
        }
       }
       cx.notify();
      });
     }).detach();
     cx.notify();
    })))
   .when_some(dbc_label, |el, lbl| {
    el.child(div().px(px(6.)).py(px(2.)).rounded(px(4.)).bg(accent().opacity(0.14)).text_color(accent()).child(lbl))
      .child(btn("can-clear-dbc", "清 DBC", false).small().on_click(cx.listener(|s, _, _, cx| {
       s.can_analyzer.clear_dbc();
       s.settings.dbc_path.clear();
       s.save();
       cx.notify();
      })))
   })
   .child(div().flex_1())
   .child(div().text_color(muted(dark)).font_family("Consolas").child(format!(
    "帧:{}  ID:{}  缺口:{}  重:{}",
    ca.total_frames, ca.summary.len(), ca.decoder.pkt_gaps, ca.decoder.pkt_dups
   )));

  let mut list = col().id("can-table-list").flex_1().min_h_0().overflow_y_scroll().px_2().gap_1().text_size(px(11.)).font_family("Consolas");
  if ca.summary_view {
   for (idx, (&key, srow)) in ca.summary.iter().enumerate() {
    let f = &srow.last_frame;
    let selected = ca.selected_key == Some(key);
    let id_str = if f.extended { format!("0x{:08X}", f.id) } else { format!("0x{:03X}", f.id) };
    let flags = format!(
     "{}{}{}{}",
     if f.extended { "E" } else { "S" },
     if f.remote { "R" } else { "-" },
     if f.fd { "F" } else { "-" },
     if f.brs { "B" } else { "-" }
    );
    let mut hex_row = row().gap_1().flex_wrap();
    if f.remote {
     hex_row = hex_row.child(div().text_color(muted(dark)).child("RTR (无载荷)"));
    } else if f.data.len() > 16 && !selected {
     let preview: Vec<String> = f.data.iter().take(16).map(|b| format!("{b:02X}")).collect();
     hex_row = hex_row.child(
      div().truncate().text_color(muted(dark))
       .child(format!("{} … ({}B)", preview.join(" "), f.data.len()))
     );
    } else {
     for (bi, b) in f.data.iter().enumerate() {
      let changed = bi < 64 && (srow.changed_mask & (1u64 << bi)) != 0;
      hex_row = hex_row.child(
       div().px(px(2.)).rounded(px(3.))
        .when(changed, |d| d.bg(accent().opacity(0.22)).text_color(accent()))
        .child(format!("{b:02X}"))
      );
     }
    }
    let decoded = ca.decode_row_signals(f);
    let msg_badge = decoded.as_ref().map(|(name, _)| (*name).to_string());
    let phys_strip = decoded.map(|(_, vals)| {
     vals.into_iter()
      .map(|(n, v, u)| if u.is_empty() { format!("{n} {v:.2}") } else { format!("{n} {v:.2}{u}") })
      .collect::<Vec<_>>()
      .join(" · ")
    });
    let mut row_content = col().flex_1().min_w_0().gap(px(2.)).child(hex_row);
    if let Some(strip) = phys_strip {
     row_content = row_content.child(div().text_color(accent()).text_size(px(10.5)).truncate().child(strip));
    }
    list = list.child(
     row().id(("can-sum", idx)).px_2().py(px(3.)).rounded(px(6.)).gap_2().items_center().cursor_pointer()
      .bg(if selected { accent().opacity(0.16) } else { surface(dark).opacity(0.25) })
      .on_click(cx.listener(move |s, _, _, cx| { s.can_analyzer.selected_key = Some(key); cx.notify(); }))
      .child(div().w(px(26.)).text_color(muted(dark)).child(format!("B{}", f.bus)))
      .child(
       col().w(px(96.)).gap(px(1.))
        .child(div().font_weight(FontWeight::BOLD).child(id_str))
        .when_some(msg_badge, |c, name| c.child(div().text_size(px(9.5)).text_color(accent()).truncate().child(name)))
      )
      .child(div().w(px(36.)).text_color(muted(dark)).child(flags))
      .child(div().w(px(28.)).text_color(muted(dark)).child(format!("{}B", f.data.len())))
      .child(div().w(px(62.)).text_color(muted(dark)).child(format!("{:.1}ms", srow.period_ms)))
      .child(div().w(px(46.)).text_color(muted(dark)).child(format!("#{}", srow.count)))
      .child(div().flex_1().min_w_0().overflow_hidden().child(row_content))
    );
   }
  } else {
   for (idx, f) in ca.trace.iter().rev().take(80).enumerate() {
    let key = (f.bus, f.extended, f.id);
    let selected = ca.selected_key == Some(key);
    let id_str = if f.extended { format!("0x{:08X}", f.id) } else { format!("0x{:03X}", f.id) };
    let data_hex = if f.remote {
     "RTR".to_string()
    } else {
     f.data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    };
    list = list.child(
     row().id(("can-tr", idx)).px_2().py(px(2.)).rounded(px(5.)).gap_2().items_center().cursor_pointer()
      .bg(if selected { accent().opacity(0.16) } else { surface(dark).opacity(0.20) })
      .on_click(cx.listener(move |s, _, _, cx| { s.can_analyzer.selected_key = Some(key); cx.notify(); }))
      .child(div().w(px(74.)).text_color(muted(dark)).child(format!("{:.1}ms", f.timestamp_us as f64 / 1000.0)))
      .child(div().w(px(24.)).text_color(muted(dark)).child(format!("B{}", f.bus)))
      .child(div().w(px(82.)).font_weight(FontWeight::BOLD).child(id_str))
      .child(div().w(px(28.)).text_color(muted(dark)).child(format!("{}B", f.data.len())))
      .child(div().flex_1().min_w_0().truncate().child(data_hex))
    );
   }
  }

  let col_header = if ca.summary_view {
   row().px_2().py(px(2.)).gap_2().items_center().text_size(px(10.5)).text_color(muted(dark))
    .border_b_1().border_color(muted(dark).opacity(0.22))
    .child(div().w(px(26.)).child("通道"))
    .child(div().w(px(96.)).child("ID / 报文"))
    .child(div().w(px(36.)).child("类型"))
    .child(div().w(px(28.)).child("长度"))
    .child(div().w(px(62.)).child("周期"))
    .child(div().w(px(46.)).child("帧数"))
    .child(div().flex_1().min_w_0().truncate().child("数据 (HEX) / DBC 物理量"))
  } else {
   row().px_2().py(px(2.)).gap_2().items_center().text_size(px(10.5)).text_color(muted(dark))
    .border_b_1().border_color(muted(dark).opacity(0.22))
    .child(div().w(px(74.)).child("时间戳"))
    .child(div().w(px(24.)).child("通道"))
    .child(div().w(px(82.)).child("ID"))
    .child(div().w(px(28.)).child("长度"))
    .child(div().flex_1().min_w_0().truncate().child("数据 (HEX)"))
  };

  let mut root = col().relative().size_full().gap_1().child(header).child(col_header).child(list);
  if let Some(key) = ca.selected_key
   && let Some(srow) = ca.summary.get(&key)
  {
   let preview_spec = can_analyzer::CanSignalSpec {
    name: format!("0x{:X}", key.2),
    bus: key.0,
    id: key.2,
    extended: key.1,
    byte_offset: ca.decode_offset,
    sample_type: ca.decode_type,
    big_endian: ca.decode_be,
    scale: ca.decode_scale,
    offset: 0.0,
    unit: String::new(),
    channel: 0,
    start_bit: if ca.decode_bit_mode { Some(ca.decode_start_bit) } else { None },
    bit_len: ca.decode_bit_len,
    signed: ca.decode_signed,
    is_float: false,
   };
   let val_text = can_analyzer::decode_can_signal(&srow.last_frame, &preview_spec)
    .map_or_else(|| "越界/无效".into(), |v| format!("= {v:.3}"));
   let max_off = srow.last_frame.data.len().saturating_sub(1) as u8;
   let max_bit = (srow.last_frame.data.len() * 8).saturating_sub(1) as u16;
   let has_dbc_msg = ca.dbc.as_ref().is_some_and(|d| d.messages.contains_key(&(key.1, key.2)));
   let mut bar = row().gap_1().pl_2().pr(px(24.)).py_1().items_center().flex_wrap().text_size(px(11.)).bg(surface(dark).opacity(0.45))
    .child(div().font_family("Consolas").font_weight(FontWeight::BOLD).child(format!("0x{:X}", key.2)))
    .child(btn("dec-mode", if ca.decode_bit_mode { "位域" } else { "字节" }, ca.decode_bit_mode).small().on_click(cx.listener(|s, _, _, cx| {
     s.can_analyzer.decode_bit_mode = !s.can_analyzer.decode_bit_mode;
     s.open_menu = None;
     cx.notify();
    })));
   if ca.decode_bit_mode {
    bar = bar
     .child(btn("dec-bit-dec", "-", false).small().on_click(cx.listener(|s, _, _, cx| {
      s.can_analyzer.decode_start_bit = s.can_analyzer.decode_start_bit.saturating_sub(1);
      cx.notify();
     })))
     .child(btn("dec-bit-pick", format!("b{}", ca.decode_start_bit), self.open_menu == Some(DropdownMenu::CanStartBit)).small().child(icon("chevron-down").size(px(10.))).on_click(cx.listener(|s, _, _, cx| {
      s.open_menu = if s.open_menu == Some(DropdownMenu::CanStartBit) { None } else { Some(DropdownMenu::CanStartBit) };
      cx.notify();
     })))
     .child(btn("dec-bit-inc", "+", false).small().on_click(cx.listener(move |s, _, _, cx| {
      if s.can_analyzer.decode_start_bit < max_bit { s.can_analyzer.decode_start_bit += 1; }
      cx.notify();
     })))
     .child(btn("dec-len-dec", "-", false).small().on_click(cx.listener(|s, _, _, cx| {
      if s.can_analyzer.decode_bit_len > 1 { s.can_analyzer.decode_bit_len -= 1; }
      cx.notify();
     })))
     .child(btn("dec-len-pick", format!("{}b", ca.decode_bit_len), self.open_menu == Some(DropdownMenu::CanBitLen)).small().child(icon("chevron-down").size(px(10.))).on_click(cx.listener(|s, _, _, cx| {
      s.open_menu = if s.open_menu == Some(DropdownMenu::CanBitLen) { None } else { Some(DropdownMenu::CanBitLen) };
      cx.notify();
     })))
     .child(btn("dec-len-inc", "+", false).small().on_click(cx.listener(|s, _, _, cx| {
      if s.can_analyzer.decode_bit_len < 32 { s.can_analyzer.decode_bit_len += 1; }
      cx.notify();
     })))
     .child(btn("dec-sign", if ca.decode_signed { "有符号" } else { "无符号" }, ca.decode_signed).small().on_click(cx.listener(|s, _, _, cx| {
      s.can_analyzer.decode_signed = !s.can_analyzer.decode_signed;
      cx.notify();
     })));
   } else {
    bar = bar
     .child(btn("dec-off-dec", "-", false).small().on_click(cx.listener(|s, _, _, cx| {
      s.can_analyzer.decode_offset = s.can_analyzer.decode_offset.saturating_sub(1);
      cx.notify();
     })))
     .child(btn("dec-off-pick", format!("B{}", ca.decode_offset), self.open_menu == Some(DropdownMenu::CanOffset)).small().child(icon("chevron-down").size(px(10.))).on_click(cx.listener(|s, _, _, cx| {
      s.open_menu = if s.open_menu == Some(DropdownMenu::CanOffset) { None } else { Some(DropdownMenu::CanOffset) };
      cx.notify();
     })))
     .child(btn("dec-off-inc", "+", false).small().on_click(cx.listener(move |s, _, _, cx| {
      if s.can_analyzer.decode_offset < max_off { s.can_analyzer.decode_offset += 1; }
      cx.notify();
     })))
     .child(btn("dec-type", ca.decode_type.label(), self.open_menu==Some(DropdownMenu::CanType)).small().child(icon("chevron-down").size(px(11.))).on_click(cx.listener(|s, _, _, cx| {
      s.open_menu = if s.open_menu == Some(DropdownMenu::CanType) { None } else { Some(DropdownMenu::CanType) };
      cx.notify();
     })));
   }
   bar = bar
    .child(btn("dec-end", if ca.decode_be { "BE" } else { "LE" }, self.open_menu==Some(DropdownMenu::CanEndian)).small().child(icon("chevron-down").size(px(11.))).on_click(cx.listener(|s, _, _, cx| {
     s.open_menu = if s.open_menu == Some(DropdownMenu::CanEndian) { None } else { Some(DropdownMenu::CanEndian) };
     cx.notify();
    })))
    .child(btn("dec-scale", format!("×{}", ca.decode_scale), self.open_menu==Some(DropdownMenu::CanScale)).small().child(icon("chevron-down").size(px(11.))).on_click(cx.listener(|s, _, _, cx| {
     s.open_menu = if s.open_menu == Some(DropdownMenu::CanScale) { None } else { Some(DropdownMenu::CanScale) };
     cx.notify();
    })))
    .child(div().flex_1().font_family("Consolas").text_color(accent()).child(val_text))
    .when(has_dbc_msg, |el| {
     el.child(btn("dec-bind-all", "一键入波", true).small().tooltip("将当前 ID 的所有 DBC/预设信号绑定到波形通道").on_click(cx.listener(move |s, _, _, cx| {
      s.bind_dbc_id_to_wave(key.0, key.1, key.2);
      cx.notify();
     })))
    })
    .child(btn("dec-add-wave", "加入波形", !has_dbc_msg).small().on_click(cx.listener(move |s, _, _, cx| {
     let start_bit = if s.can_analyzer.decode_bit_mode { Some(s.can_analyzer.decode_start_bit) } else { None };
     let Some(ch) = s.alloc_can_channel(key.0, key.1, key.2, start_bit, s.can_analyzer.decode_offset, s.can_analyzer.decode_bit_len) else {
      s.log("最多绑定 32 个 CAN 信号"); cx.notify(); return;
     };
     let spec = can_analyzer::CanSignalSpec {
      name: if s.can_analyzer.decode_bit_mode {
       format!("0x{:X}_b{}({})", key.2, s.can_analyzer.decode_start_bit, s.can_analyzer.decode_bit_len)
      } else {
       format!("0x{:X}_B{}", key.2, s.can_analyzer.decode_offset)
      },
      bus: key.0,
      id: key.2,
      extended: key.1,
      byte_offset: s.can_analyzer.decode_offset,
      sample_type: s.can_analyzer.decode_type,
      big_endian: s.can_analyzer.decode_be,
      scale: s.can_analyzer.decode_scale,
      offset: 0.0,
      unit: String::new(),
      channel: ch,
      start_bit: if s.can_analyzer.decode_bit_mode { Some(s.can_analyzer.decode_start_bit) } else { None },
      bit_len: s.can_analyzer.decode_bit_len,
      signed: s.can_analyzer.decode_signed,
      is_float: false,
     };
     if let Some(c) = s.settings.channels.get_mut(ch) {
      c.name = spec.name.clone();
     }
     s.settings.count = s.settings.count.max(ch + 1);
     s.can_analyzer.add_signal(spec);
     if let Some(tile) = s.active_tiles_mut().iter_mut().find(|t| t.kind() == TileKind::Wave) {
      tile.mask |= 1u32 << ch;
     }
     s.dirty();
     cx.notify();
    })));
   root = root.child(bar);
   match self.open_menu {
    Some(DropdownMenu::CanType) => {
     use can_analyzer::CanSampleType as T;
     let mut menu = col().gap(px(2.)).p(px(5.)).rounded_xl().border_1().border_color(rim_color(dark))
      .bg(glass_float(dark, self.settings.opacity)).shadow_lg().w(px(76.));
     for (idx, t) in [T::U8, T::I8, T::U16, T::I16, T::U32, T::I32, T::F32].into_iter().enumerate() {
      menu = menu.child(btn(("opt-ctype", idx), t.label(), ca.decode_type == t).small().on_click(cx.listener(move |s, _, _, cx| {
       s.can_analyzer.decode_type = t;
       s.open_menu = None;
       cx.notify();
      })));
     }
     root = root.child(div().absolute().bottom(px(44.)).left(px(165.)).child(menu));
    }
    Some(DropdownMenu::CanEndian) => {
     let menu = col().gap(px(2.)).p(px(5.)).rounded_xl().border_1().border_color(rim_color(dark))
      .bg(glass_float(dark, self.settings.opacity)).shadow_lg().w(px(96.))
      .child(btn("opt-end-le", "LE (小端)", !ca.decode_be).small().on_click(cx.listener(|s, _, _, cx| {
       s.can_analyzer.decode_be = false; s.open_menu = None; cx.notify();
      })))
      .child(btn("opt-end-be", "BE (大端)", ca.decode_be).small().on_click(cx.listener(|s, _, _, cx| {
       s.can_analyzer.decode_be = true; s.open_menu = None; cx.notify();
      })));
     root = root.child(div().absolute().bottom(px(44.)).left(px(220.)).child(menu));
    }
    Some(DropdownMenu::CanScale) => {
     let mut menu = col().gap(px(2.)).p(px(5.)).rounded_xl().border_1().border_color(rim_color(dark))
      .bg(glass_float(dark, self.settings.opacity)).shadow_lg().w(px(88.));
     for (idx, sc) in [10.0_f64, 1.0, 0.1, 0.01, 0.001, 0.0001].into_iter().enumerate() {
      let active = (ca.decode_scale - sc).abs() < 1e-7;
      menu = menu.child(btn(("opt-scale", idx), format!("×{sc}"), active).small().on_click(cx.listener(move |s, _, _, cx| {
       s.can_analyzer.decode_scale = sc;
       s.open_menu = None;
       cx.notify();
      })));
     }
     root = root.child(div().absolute().bottom(px(44.)).left(px(265.)).child(menu));
    }
    Some(DropdownMenu::CanOffset) => {
     let total = (max_off as usize) + 1;
     let mut menu = col().gap(px(3.)).p(px(6.)).rounded_xl().border_1().border_color(rim_color(dark))
      .bg(glass_float(dark, self.settings.opacity)).shadow_lg()
      .child(div().text_size(px(10.5)).text_color(muted(dark)).child(format!("选择起始字节 (0..{max_off})")));
     for base in (0..total).step_by(8) {
      let mut r = row().gap(px(3.));
      for off in base..(base + 8).min(total) {
       let off_u8 = off as u8;
       r = r.child(div().w(px(38.)).child(btn(("opt-off", off), format!("{off}"), ca.decode_offset == off_u8).small().on_click(cx.listener(move |s, _, _, cx| {
        s.can_analyzer.decode_offset = off_u8;
        s.open_menu = None;
        cx.notify();
       }))));
      }
      menu = menu.child(r);
     }
     root = root.child(div().absolute().bottom(px(44.)).left(px(95.)).child(menu));
    }
    Some(DropdownMenu::CanStartBit) => {
     let total_bytes = (max_off as usize) + 1;
     let mut menu = col().gap(px(3.)).p(px(6.)).rounded_xl().border_1().border_color(rim_color(dark))
      .bg(glass_float(dark, self.settings.opacity)).shadow_lg();
     if total_bytes <= 8 {
      menu = menu.child(div().text_size(px(10.5)).text_color(muted(dark)).child("选择起始位 (行=字节, 列=b7..b0)"));
      for byte_idx in 0..total_bytes {
       let mut r = row().gap(px(3.)).items_center()
        .child(div().w(px(22.)).text_size(px(10.)).text_color(muted(dark)).child(format!("B{byte_idx}")));
       for bit_in_byte in (0..8).rev() {
        let bit = (byte_idx * 8 + bit_in_byte) as u16;
        r = r.child(div().w(px(38.)).child(btn(("opt-bit", bit as usize), format!("{bit}"), ca.decode_start_bit == bit).small().on_click(cx.listener(move |s, _, _, cx| {
         s.can_analyzer.decode_start_bit = bit;
         s.open_menu = None;
         cx.notify();
        }))));
       }
       menu = menu.child(r);
      }
     } else {
      let cur_byte = (ca.decode_start_bit / 8) as usize;
      let cur_bit = (ca.decode_start_bit % 8) as usize;
      menu = menu.child(div().text_size(px(10.5)).text_color(muted(dark)).child(format!("先选字节 (B{cur_byte}) 再选位 (b{cur_bit})")));
      for base in (0..total_bytes).step_by(8) {
       let mut r = row().gap(px(3.));
       for b_idx in base..(base + 8).min(total_bytes) {
        r = r.child(div().w(px(44.)).child(btn(("opt-sbyte", b_idx), format!("B{b_idx}"), cur_byte == b_idx).small().on_click(cx.listener(move |s, _, _, cx| {
         let bit_in_b = s.can_analyzer.decode_start_bit % 8;
         s.can_analyzer.decode_start_bit = (b_idx as u16) * 8 + bit_in_b;
         cx.notify();
        }))));
       }
       menu = menu.child(r);
      }
      let mut bit_row = row().gap(px(3.)).pt(px(3.)).border_t_1().border_color(muted(dark).opacity(0.2));
      for bit_in_byte in (0..8).rev() {
       bit_row = bit_row.child(div().w(px(38.)).child(btn(("opt-sbit", bit_in_byte), format!("b{bit_in_byte}"), cur_bit == bit_in_byte).small().on_click(cx.listener(move |s, _, _, cx| {
        let byte_part = (s.can_analyzer.decode_start_bit / 8) * 8;
        s.can_analyzer.decode_start_bit = byte_part + (bit_in_byte as u16);
        s.open_menu = None;
        cx.notify();
       }))));
      }
      menu = menu.child(bit_row);
     }
     root = root.child(div().absolute().bottom(px(44.)).left(px(95.)).child(menu));
    }
    Some(DropdownMenu::CanBitLen) => {
     let lens: [u8; 9] = [1, 4, 8, 10, 12, 14, 16, 24, 32];
     let mut menu = col().gap(px(3.)).p(px(6.)).rounded_xl().border_1().border_color(rim_color(dark))
      .bg(glass_float(dark, self.settings.opacity)).shadow_lg()
      .child(div().text_size(px(10.5)).text_color(muted(dark)).child("位宽 (bit)"));
     for chunk in lens.chunks(3) {
      let mut r = row().gap(px(3.));
      for &l in chunk {
       r = r.child(div().w(px(54.)).child(btn(("opt-blen", l as usize), format!("{l}b"), ca.decode_bit_len == l).small().on_click(cx.listener(move |s, _, _, cx| {
        s.can_analyzer.decode_bit_len = l;
        s.open_menu = None;
        cx.notify();
       }))));
      }
      menu = menu.child(r);
     }
     root = root.child(div().absolute().bottom(px(44.)).left(px(165.)).child(menu));
    }
    _ => {}
   }
  }
  root.into_any_element()
 }

 fn board(&self,width:f32,height:f32,cx:&mut Context<Self>)->AnyElement{
 let dark=self.settings.dark;
 let active=self.active_tiles();
 let count=active.len();
 let rects=Self::layout_tiles(active,width,height);
 let mut content_h=height;
 if self.focus.is_none(){
  content_h=Self::auto_canvas_height(count,width,height);
  for &(_,ty,_,th,_) in &rects{
   content_h=content_h.max(ty+th);
  }
 }
 let scrollable=self.focus.is_none() && content_h>height+1.;
 let mut canvas=div().id("board").relative().w(px(width)).h(px(content_h)).flex_shrink_0();
 let channels=self.channel_defs();
 if active.is_empty(){
 canvas=canvas.child(self.card().w_full().h(px(height)).justify_center().items_center().gap_3()
 .child(icon("chart-no-axes-combined").size(px(36.)).text_color(muted(dark)))
 .child(row().gap_3().child(btn("empty-wave","添加波形图",true).on_click(cx.listener(|s,_,_,cx|{s.insert(0,false,7);cx.notify()})))
 .child(btn("empty-values","添加数值表",false).on_click(cx.listener(|s,_,_,cx|{s.insert(0,true,7);cx.notify()}))))
 .on_drop(cx.listener(|s,d:&Drag,_,cx|{s.drop_tile(0,*d);cx.notify()})));
 }
 let mut order:Vec<usize>=(0..count).collect();
 if count>1 && self.selected<count{
  order.retain(|&idx|idx!=self.selected);
  order.push(self.selected);
 }
 for i in order{
 let tile=&active[i];
 let kind=tile.kind();
 if self.focus.is_some()&&self.focus!=Some(i){continue}
 let big=self.focus==Some(i);
 let (tx,ty,tw,th,_)=if big{(0.,0.,width,height,true)}else{rects[i]};
 let head=row().id(("move",i)).px_2().h(px(34.)).flex_shrink_0().gap_1().cursor(CursorStyle::OpenHand)
 .on_mouse_down(MouseButton::Left,cx.listener(move|s,e:&MouseDownEvent,_,cx|{
 cx.stop_propagation();
 if e.click_count==2{s.focus_tile(i)}
 else{s.selected=i;s.resize=Some(Resize::MoveTile{index:i,dx:f32::from(e.position.x)-tx,dy:f32::from(e.position.y)-ty})}
 cx.notify()
 }))
 .child(row().gap_1().text_color(muted(dark)).child(icon("grip-vertical").size(px(14.))).child(match kind{TileKind::Values=>"数值表",TileKind::CanTable=>"CAN 报文表",TileKind::Wave=>"波形图"}))
 .child(div().flex_1())
 .child(tool(("bind",i),"plus","绑定通道").on_click(cx.listener(move|s,_,_,cx|{s.selected=i;s.motor_tab=false;s.side_hidden=false;cx.notify()})))
 .child(tool(("focus",i),if big{"minimize-2"}else{"maximize-2"},"聚焦或还原").on_click(cx.listener(move|s,_,_,cx|{s.focus_tile(i);cx.notify()})))
 .child(tool(("del",i),"x","移除组件").on_click(cx.listener(move|s,_,_,cx|{s.remove(i);cx.notify()})));
 let chart=match kind {
  TileKind::CanTable => self.can_table_view(dark, cx),
  TileKind::Values => self.scope.render(i,tile.mask,&channels,dark,self.settings.line_width,self.settings.decimals,true,cx),
  TileKind::Wave => self.scope.render(i,tile.mask,&channels,dark,self.settings.line_width,self.settings.decimals,false,cx),
 };
 canvas=canvas.child(self.card().id(("tile",i)).absolute().left(px(tx.floor())).top(px(ty.floor())).w(px(tw.floor())).h(px(th.floor()))
 .when(self.selected==i && count>1,|s|s.border_color(accent().opacity(0.6)))
 .on_mouse_down(MouseButton::Left,cx.listener(move|s,_,_,cx|{s.selected=i;cx.notify()}))
 .on_drop(cx.listener(move|s,d:&Drag,_,cx|{s.drop_tile(i,*d);cx.notify()}))
 .child(head).child(div().flex_1().min_h_0().child(chart))
 .when(!big,|s|s.child(div().id(("resize",i)).absolute().bottom_0().right_0().size(px(20.)).text_color(muted(dark)).cursor(CursorStyle::ResizeUpLeftDownRight).child(icon("move-diagonal-2").size(px(14.)))
 .on_mouse_down(MouseButton::Left,cx.listener(move|s,e:&MouseDownEvent,_,cx|{
 cx.stop_propagation();if e.click_count==2{if let Some(t)=s.active_tiles_mut().get_mut(i){t.x=-1.;t.y=-1.;t.width=0.;t.height=0.;s.dirty()}}
 else{s.resize=Some(Resize::Tile{index:i,x:f32::from(e.position.x)-tw,y:f32::from(e.position.y)-th})}cx.notify()
 })))));
 }
 if scrollable{
  div().id("board-scroll").w(px(width)).h(px(height)).overflow_y_scroll().child(canvas).into_any_element()
 }else{
  canvas.overflow_hidden().into_any_element()
 }
 }
 pub(super) fn workbench(&mut self,w:&mut Window,cx:&mut Context<Self>)->AnyElement{
 let size=w.viewport_size();
 let total=(f32::from(size.width)-96.).max(640.);
 let side=if self.side_hidden{0.}else{self.settings.side.clamp(280.,(total*0.30).max(280.))};
 let width=(total-side-if self.side_hidden{0.}else{12.}).max(320.);
 let height=(f32::from(size.height)-172.).max(300.);
 let bottom=self.settings.console.clamp(156.,(height-180.).max(156.));
 let graph_height=if self.console_hidden{height}else{height-bottom-12.};
 let mut center=col().flex_1().min_w_0().min_h_0().h_full().overflow_hidden();
 if !self.console_full{center=center.child(self.board(width,graph_height,cx))}
 if !self.console_hidden{
 if !self.console_full{center=center.child(row().id("bottom-grip").justify_center().h(px(12.)).cursor(CursorStyle::ResizeUpDown).child(div().w(px(45.)).h(px(3.)).rounded_full().bg(muted(self.settings.dark).opacity(0.34)))
 .on_mouse_down(MouseButton::Left,cx.listener(move|s,e:&MouseDownEvent,_,_|s.resize=Some(Resize::Console(f32::from(e.position.y)+bottom)))))}
 center=center.child(self.card().when(self.console_full,|s|s.flex_1()).when(!self.console_full,|s|s.h(px(bottom)).flex_shrink_0()).child(self.terminal_view(w,cx)));
 }
 let mut body=row().min_h_0().flex_1().child(center);
 if !self.side_hidden{
 let pane=if self.motor_tab{self.motor_panel(w,cx)}else{self.channels(w,cx)};
 body=body.child(row().h_full().id("side-grip").justify_center().w(px(12.)).cursor(CursorStyle::ResizeLeftRight).child(div().h(px(38.)).w(px(3.)).rounded_full().bg(muted(self.settings.dark).opacity(0.25)))
 .on_mouse_down(MouseButton::Left,cx.listener(move|s,e:&MouseDownEvent,_,_|s.resize=Some(Resize::Side(f32::from(e.position.x)+side)))))
 .child(self.card().h_full().w(px(side)).flex_shrink_0().child(row().p_3().gap_2().justify_center()
 .child(btn("channels","组件与通道",!self.motor_tab).on_click(cx.listener(|s,_,_,cx|{s.motor_tab=false;cx.notify()})))
 .child(btn("motor","电机调参",self.motor_tab).on_click(cx.listener(|s,_,_,cx|{s.motor_tab=true;cx.notify()})))).child(pane));
 }
 let mut outer = col().relative().flex_1().min_h_0().gap(px(7.)).child(self.toolbar(cx)).child(body);
 if self.open_menu == Some(DropdownMenu::Protocol) && !self.console_full {
  let dark = self.settings.dark;
  let mut menu = col().gap(px(2.)).p(px(5.)).rounded_xl().border_1().border_color(rim_color(dark))
   .bg(glass_float(dark, self.settings.opacity)).shadow_lg().w(px(108.));
  for (idx, (proto, lbl)) in [
   (Protocol::Auto, "自动识别"),
   (Protocol::A55a, "A5 5A"),
   (Protocol::Txt, "TXT"),
  ].into_iter().enumerate() {
   menu = menu.child(btn(("opt-proto", idx), lbl, self.settings.protocol == proto).small().on_click(cx.listener(move |s, _, _, cx| {
    s.settings.protocol = proto;
    s.link.set_protocol(proto);
    s.clear_scope();
    s.open_menu = None;
    s.dirty();
    cx.notify();
   })));
  }
  outer = outer.child(div().absolute().top(px(44.)).left(px(140.)).child(menu));
 }
 outer
 .on_mouse_up(MouseButton::Left,cx.listener(|s,_,_,_|s.resize=None))
 .on_mouse_up_out(MouseButton::Left,cx.listener(|s,_,_,_|s.resize=None))
 .on_mouse_move(cx.listener(move|s,e:&MouseMoveEvent,_,cx|{
 if !e.dragging(){s.resize=None;return}
 let x=f32::from(e.position.x);let y=f32::from(e.position.y);
 match s.resize{
 Some(Resize::Side(start))=>s.settings.side=(start-x).clamp(305.,(total-525.).max(305.)),
 Some(Resize::Console(start))=>s.settings.console=(start-y).clamp(156.,(height-180.).max(156.)),
 Some(Resize::Tile{index,x:left,y:top})=>if let Some(tile)=s.active_tiles_mut().get_mut(index){tile.width=(x-left).clamp(240.,width);tile.height=(y-top).clamp(160.,graph_height)},
 Some(Resize::MoveTile{index,dx,dy})=>if let Some(tile)=s.active_tiles_mut().get_mut(index){
  let tw=if tile.width>1.{tile.width}else if tile.width>0.{tile.width*width}else{width*0.5};
  let th=if tile.height>0.{tile.height}else{graph_height*0.5};
  tile.x=(x-dx).clamp(0.,(width-tw).max(0.));
  tile.y=(y-dy).clamp(0.,(graph_height-th).max(0.));
 },
 None=>return
 }
 s.dirty();cx.notify()
 })).into_any_element()
 }
}

#[cfg(test)]
mod layout_tests {
    use super::Rotor;
    use crate::settings::Tile;

    fn rects_overlap(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
        a.0 < b.0 + b.2 - 0.5 && a.0 + a.2 > b.0 + 0.5 && a.1 < b.1 + b.3 - 0.5 && a.1 + a.3 > b.1 + 0.5
    }

    #[test]
    fn auto_layout_never_overlaps_when_first_tile_enlarged() {
        for &(w, h) in &[(960.0_f32, 600.0_f32), (1280.0_f32, 800.0_f32)] {
            for &count in &[1usize, 3, 6] {
                let mut tiles: Vec<Tile> = (0..count).map(|_| Tile::new(false, 7)).collect();
                tiles[0].width = w * 0.72;
                tiles[0].height = h * 0.65;
                let rects = Rotor::layout_tiles(&tiles, w, h);
                assert_eq!(rects.len(), count);
                for i in 0..count {
                    assert!(rects[i].2 >= 240.0 && rects[i].3 >= 160.0);
                    assert!(rects[i].0 + rects[i].2 <= w + 0.5);
                    for j in (i + 1)..count {
                        assert!(
                            !rects_overlap(
                                (rects[i].0, rects[i].1, rects[i].2, rects[i].3),
                                (rects[j].0, rects[j].1, rects[j].2, rects[j].3),
                            ),
                            "overlap at {w}x{h} count={count} between {i} and {j}: {:?} vs {:?}",
                            rects[i],
                            rects[j]
                        );
                    }
                }
            }
        }
    }
}
