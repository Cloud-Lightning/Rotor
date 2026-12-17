use crate::io::Protocol;
use serde::{Serialize,Deserialize};
use std::path::PathBuf;
use std::fs;

pub const COLORS:[u32;10]=[0x2675ee,0x00aa8c,0xf47d46,0x9064ef,0xda517a,0x16a3c8,0xeeaa2e,0x769741,0x6275ac,0xb57345];

#[derive(Clone,Serialize,Deserialize)]
pub struct Channel { pub name:String, pub color:u32 }
impl Channel {
 pub fn new(i:usize)->Self { Self{name:format!("CH{}",i+1),color:COLORS[i%COLORS.len()]} }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TileKind {
 #[default]
 Wave,
 Values,
 CanTable,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum DeskLayout {
 #[default]
 Serial,
 Can,
}
#[derive(Clone,Serialize,Deserialize)]
pub struct Tile {
 pub table:bool,
 #[serde(default)] pub kind:Option<TileKind>,
 pub mask:u32,
 #[serde(default)] pub x:f32,
 #[serde(default)] pub y:f32,
 pub width:f32,
 pub height:f32,
}
impl Tile {
 pub fn new(table:bool,mask:u32)->Self { Self::new_kind(if table { TileKind::Values } else { TileKind::Wave }, mask) }
 pub fn new_kind(kind:TileKind,mask:u32)->Self { Self{table:kind==TileKind::Values,kind:Some(kind),mask,x:-1.,y:-1.,width:0.,height:0.} }
 pub fn kind(&self)->TileKind { self.kind.unwrap_or(if self.table { TileKind::Values } else { TileKind::Wave }) }
}
#[derive(Clone,Serialize,Deserialize,PartialEq)]
pub struct Shortcut {pub text:String,pub hex:bool,pub ending:String}

#[derive(Serialize,Deserialize)]
#[serde(default)]
pub struct Settings{
 pub can_port:u16,pub dbc_path:String,
 pub dark:bool,pub sea:bool,pub opacity:f32,pub font:String,pub text_size:f32,pub bold:bool,pub repo:String,
 pub port:String,pub baud:u32,pub local:u16,pub host:String,pub remote:u16,pub tcp_port:u16,
 pub desk_layout:DeskLayout,pub tiles:Vec<Tile>,pub can_tiles:Vec<Tile>,pub channels:Vec<Channel>,pub count:usize,pub shortcuts:Vec<Shortcut>,
 pub side:f32,pub console:f32,pub side_hidden:bool,pub console_hidden:bool,pub liquid_flow:bool,pub decimals:usize,pub line_width:f32,pub protocol:Protocol,
 pub hex:bool,pub ending:String,
 pub mcp_enabled:bool,pub mcp_allow_tx:bool,
}
impl Default for Settings {
 fn default()->Self { Self{
 can_port:1343,dbc_path:String::new(),
 dark:false,sea:false,opacity:0.35,font:"Microsoft YaHei UI".into(),text_size:14.,bold:false,repo:"Cloud-Lightning".into(),
 port:String::new(),baud:115200,local:1340,host:"192.168.4.1".into(),remote:1341,tcp_port:8080,
 desk_layout:DeskLayout::Serial,tiles:vec![Tile::new(false,7)],can_tiles:vec![Tile::new_kind(TileKind::Wave,7),Tile::new_kind(TileKind::CanTable,0)],channels:(0..32).map(Channel::new).collect(),count:3,shortcuts:vec![],
 side:326.,console:222.,side_hidden:true,console_hidden:false,liquid_flow:true,decimals:3,line_width:1.25,protocol:Protocol::Auto,hex:false,ending:"LF".into(),
 mcp_enabled:true,mcp_allow_tx:false,
 }}
}
pub fn config_dir()->PathBuf{
 if let Some(path)=std::env::var_os("ROTOR_CONFIG_DIR"){return path.into()}
 std::env::home_dir().unwrap_or_default().join(".mcu_firmware_tool")
}
impl Settings{
 fn migrate(v:serde_json::Value)->Self{
 let mut s=Self::default();
 s.dark=v["theme"]=="dark";s.sea=v["theme"]=="sea";
 if let Some(n)=v["window_opacity"].as_f64(){s.opacity=n as f32}
 if let Some(font)=v["ui_font_family"].as_str(){s.font=font.to_owned()}
 if let Some(repo)=v["github_repo"].as_str(){s.repo=repo.to_owned()}
 s.text_size=(v["ui_font_size_pt"].as_f64().unwrap_or(10.)*1.35) as f32;
 s.baud=v["serial_baudrate"].as_u64().unwrap_or(115200) as u32;
 s.port=v["serial_port"].as_str().unwrap_or_default().to_string();
 let work=&v["workspace"];
 s.side=work["sideWidth"].as_f64().unwrap_or(326.) as f32;
 s.console=work["consoleHeight"].as_f64().unwrap_or(222.) as f32;
 s.decimals=work["decimals"].as_u64().unwrap_or(3) as usize;
 s.count=work["channelCount"].as_u64().unwrap_or(3).max(3) as usize;
 if let Some(list)=v["qml_channel_settings"].as_array(){
 for (item,c) in list.iter().zip(&mut s.channels){
 if let Some(name)=item["name"].as_str().filter(|n|!n.is_empty()){c.name=name.into()}
 if let Some(code)=item["color"].as_str(){c.color=u32::from_str_radix(code.trim_start_matches('#'),16).unwrap_or(c.color)&0xffffff;}
 }}
 if let Some(tiles)=work["tiles"].as_array(){
 s.tiles=tiles.iter().take(6).map(|item|{
 let mask=item["channels"].as_array().into_iter().flatten().filter_map(|v|v.as_u64()).filter(|i|*i<32).fold(0u32,|m,i|m|(1<<i));
 Tile{table:item["kind"]=="values",kind:None,mask,x:-1.,y:-1.,width:item["widthRatio"].as_f64().unwrap_or(0.) as f32,height:item["height"].as_f64().unwrap_or(0.) as f32}
 }).collect();
 }
 s.shortcuts=serde_json::from_value(v["terminal_shortcuts"].clone()).unwrap_or_default();
 s
 }
 pub fn load()->Self {
 let dir=config_dir();
 let mut s:Self=fs::read(dir.join("rotor.json")).ok().and_then(|data|serde_json::from_slice(&data).ok())
 .or_else(||fs::read(dir.join("config.json")).ok().and_then(|data|serde_json::from_slice(&data).ok()).map(Self::migrate)).unwrap_or_default();
 s.tiles.truncate(6);s.can_tiles.truncate(6);s.shortcuts.truncate(8);
 s.channels.truncate(32);
 for i in s.channels.len()..32{s.channels.push(Channel::new(i))}
 s.count=s.count.max(s.tiles.iter().map(|t|32-t.mask.leading_zeros() as usize).max().unwrap_or(0)).clamp(1,32);
 s.opacity=s.opacity.clamp(0.10,0.90);s.text_size=s.text_size.clamp(12.,18.);s.decimals=s.decimals.min(7);s.line_width=s.line_width.clamp(0.5,4.);
 s
 }
 pub fn save(&self)->anyhow::Result<()>{
 let dir=config_dir();fs::create_dir_all(&dir)?;
 let temp=tempfile::NamedTempFile::new_in(&dir)?;
 serde_json::to_writer_pretty(temp.as_file(),self)?;
 temp.persist(dir.join("rotor.json"))?;
 Ok(())
 }
}
#[cfg(test)]
mod tests {
 use super::*;
 #[test] fn imports_old_layout(){
 let prefs=Settings::migrate(serde_json::json!({"theme":"dark","workspace":{"tiles":[{"kind":"values","channels":[0,2,31,32]}]},"qml_channel_settings":[{"name":"相电流","color":"#aa00bb"}]}));
 assert!(prefs.dark && prefs.tiles[0].table);
 assert_eq!(prefs.tiles[0].mask,0x80000005);
 assert_eq!(prefs.channels[0].color,0xaa00bb);
 }
 #[test] fn migrates_legacy_tile_kind_and_dual_layouts(){
  let legacy: Settings = serde_json::from_str(r#"{"tiles":[{"table":true,"mask":3,"width":0,"height":0},{"table":false,"mask":5,"width":0,"height":0}]}"#).unwrap();
  assert_eq!(legacy.tiles[0].kind(), TileKind::Values);
  assert_eq!(legacy.tiles[1].kind(), TileKind::Wave);
  assert_eq!(legacy.desk_layout, DeskLayout::Serial);
  assert_eq!(legacy.can_tiles.len(), 2);
  assert_eq!(legacy.can_tiles[1].kind(), TileKind::CanTable);
 }
}
