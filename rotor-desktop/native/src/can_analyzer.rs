use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CanFrameRecord {
    pub(crate) timestamp_us: u64,
    pub(crate) frame_seq: u32,
    pub(crate) id: u32,
    pub(crate) bus: u8,
    pub(crate) extended: bool,
    pub(crate) remote: bool,
    pub(crate) fd: bool,
    pub(crate) brs: bool,
    pub(crate) esi: bool,
    pub(crate) raw_dlc: u8,
    pub(crate) data: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub(crate) enum CanSampleType {
    U8,
    I8,
    #[default]
    U16,
    I16,
    U32,
    I32,
    F32,
}

impl CanSampleType {
    pub(crate) fn size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::U8 => "U8",
            Self::I8 => "I8",
            Self::U16 => "U16",
            Self::I16 => "I16",
            Self::U32 => "U32",
            Self::I32 => "I32",
            Self::F32 => "F32",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::U8 => Self::I8,
            Self::I8 => Self::U16,
            Self::U16 => Self::I16,
            Self::I16 => Self::U32,
            Self::U32 => Self::I32,
            Self::I32 => Self::F32,
            Self::F32 => Self::U8,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CanSignalSpec {
    pub(crate) name: String,
    pub(crate) bus: u8,
    pub(crate) id: u32,
    pub(crate) extended: bool,
    pub(crate) byte_offset: u8,
    pub(crate) sample_type: CanSampleType,
    pub(crate) big_endian: bool,
    pub(crate) scale: f64,
    pub(crate) offset: f64,
    pub(crate) unit: String,
    pub(crate) channel: usize,
    #[serde(default)]
    pub(crate) start_bit: Option<u16>,
    #[serde(default)]
    pub(crate) bit_len: u8,
    #[serde(default)]
    pub(crate) signed: bool,
    #[serde(default)]
    pub(crate) is_float: bool,
}

pub(crate) fn extract_bits(data: &[u8], start_bit: u16, bit_len: u8, big_endian: bool) -> Option<u64> {
    if bit_len == 0 || bit_len > 64 {
        return None;
    }
    let mut raw = 0u64;
    if !big_endian {
        // Intel / Little-Endian (@1): LSB-first from start_bit
        let end_bit = start_bit as usize + bit_len as usize;
        if end_bit > data.len() * 8 {
            return None;
        }
        for i in 0..bit_len as usize {
            let b_idx = start_bit as usize + i;
            let byte = data[b_idx / 8];
            let bit = (byte >> (b_idx % 8)) & 1;
            raw |= (bit as u64) << i;
        }
    } else {
        // Motorola / Big-Endian (@0): start_bit is MSB in Vector DBC convention
        let mut cur_byte = (start_bit as usize) / 8;
        let mut cur_bit = (start_bit as usize) % 8;
        for _ in 0..bit_len as usize {
            if cur_byte >= data.len() {
                return None;
            }
            let bit = (data[cur_byte] >> cur_bit) & 1;
            raw = (raw << 1) | (bit as u64);
            if cur_bit == 0 {
                cur_byte += 1;
                cur_bit = 7;
            } else {
                cur_bit -= 1;
            }
        }
    }
    Some(raw)
}

pub(crate) fn decode_bits_value(
    data: &[u8],
    start_bit: u16,
    bit_len: u8,
    big_endian: bool,
    signed: bool,
    is_float: bool,
    scale: f64,
    offset: f64,
) -> Option<f32> {
    let raw_u64 = extract_bits(data, start_bit, bit_len, big_endian)?;
    let val = if is_float && bit_len == 32 {
        let f = f32::from_bits(raw_u64 as u32);
        if !f.is_finite() {
            return None;
        }
        f as f64
    } else if signed && bit_len < 64 {
        let sign_bit = 1u64 << (bit_len - 1);
        if (raw_u64 & sign_bit) != 0 {
            let mask = !((1u64 << bit_len) - 1);
            ((raw_u64 | mask) as i64) as f64
        } else {
            raw_u64 as f64
        }
    } else if signed {
        (raw_u64 as i64) as f64
    } else {
        raw_u64 as f64
    };
    let phys = (val * scale + offset) as f32;
    phys.is_finite().then_some(phys)
}

pub(crate) fn decode_can_signal(frame: &CanFrameRecord, spec: &CanSignalSpec) -> Option<f32> {
    if frame.remote {
        return None;
    }
    if let Some(sb) = spec.start_bit {
        return decode_bits_value(
            &frame.data,
            sb,
            spec.bit_len,
            spec.big_endian,
            spec.signed,
            spec.is_float,
            spec.scale,
            spec.offset,
        );
    }
    let off = spec.byte_offset as usize;
    let sz = spec.sample_type.size();
    if off.checked_add(sz)? > frame.data.len() {
        return None;
    }
    let s = &frame.data[off..off + sz];
    let raw: f64 = match spec.sample_type {
        CanSampleType::U8 => s[0] as f64,
        CanSampleType::I8 => (s[0] as i8) as f64,
        CanSampleType::U16 => {
            let v = if spec.big_endian {
                u16::from_be_bytes([s[0], s[1]])
            } else {
                u16::from_le_bytes([s[0], s[1]])
            };
            v as f64
        }
        CanSampleType::I16 => {
            let v = if spec.big_endian {
                i16::from_be_bytes([s[0], s[1]])
            } else {
                i16::from_le_bytes([s[0], s[1]])
            };
            v as f64
        }
        CanSampleType::U32 => {
            let v = if spec.big_endian {
                u32::from_be_bytes([s[0], s[1], s[2], s[3]])
            } else {
                u32::from_le_bytes([s[0], s[1], s[2], s[3]])
            };
            v as f64
        }
        CanSampleType::I32 => {
            let v = if spec.big_endian {
                i32::from_be_bytes([s[0], s[1], s[2], s[3]])
            } else {
                i32::from_le_bytes([s[0], s[1], s[2], s[3]])
            };
            v as f64
        }
        CanSampleType::F32 => {
            let v = if spec.big_endian {
                f32::from_be_bytes([s[0], s[1], s[2], s[3]])
            } else {
                f32::from_le_bytes([s[0], s[1], s[2], s[3]])
            };
            if !v.is_finite() {
                return None;
            }
            v as f64
        }
    };
    let phys = (raw * spec.scale + spec.offset) as f32;
    phys.is_finite().then_some(phys)
}

#[derive(Clone, Debug)]
pub(crate) struct DbcSignal {
    pub(crate) name: String,
    pub(crate) start_bit: u16,
    pub(crate) bit_len: u8,
    pub(crate) big_endian: bool,
    pub(crate) signed: bool,
    pub(crate) is_float: bool,
    pub(crate) scale: f64,
    pub(crate) offset: f64,
    pub(crate) unit: String,
}

#[derive(Clone, Debug)]
pub(crate) struct DbcMessage {
    pub(crate) id: u32,
    pub(crate) extended: bool,
    pub(crate) name: String,
    pub(crate) dlc: u8,
    pub(crate) signals: Vec<DbcSignal>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DbcDatabase {
    pub(crate) source_name: String,
    pub(crate) messages: BTreeMap<(bool, u32), DbcMessage>,
}

fn parse_dbc_id(raw_str: &str) -> Option<(bool, u32)> {
    let raw: u32 = raw_str.trim().parse().ok()?;
    let extended = (raw & 0x8000_0000) != 0;
    let id = raw & 0x1FFF_FFFF;
    Some((extended, id))
}

pub(crate) fn parse_dbc(text: &str) -> DbcDatabase {
    let mut db = DbcDatabase::default();
    let mut cur_key: Option<(bool, u32)> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("BO_ ") {
            cur_key = None;
            let mut parts = rest.split_whitespace();
            let Some(id_tok) = parts.next() else { continue };
            let Some((extended, id)) = parse_dbc_id(id_tok) else { continue };
            let Some(name_tok) = parts.next() else { continue };
            let name = name_tok.trim_end_matches(':').to_string();
            let dlc = parts.next().and_then(|s| s.parse::<u8>().ok()).unwrap_or(8);
            db.messages.insert(
                (extended, id),
                DbcMessage {
                    id,
                    extended,
                    name,
                    dlc,
                    signals: Vec::new(),
                },
            );
            cur_key = Some((extended, id));
        } else if let Some(rest) = line.strip_prefix("SG_ ") {
            let Some(key) = cur_key else { continue };
            let Some(colon_idx) = rest.find(':') else { continue };
            let left = rest[..colon_idx].trim();
            let right = rest[colon_idx + 1..].trim();
            let sig_name = left.split_whitespace().next().unwrap_or("").to_string();
            if sig_name.is_empty() {
                continue;
            }
            // Format: <start>|<len>@<0|1><+|-> (<scale>,<offset>) [<min>|<max>] "<unit>" ...
            let mut r_parts = right.split_whitespace();
            let Some(bit_spec) = r_parts.next() else { continue };
            let Some(at_idx) = bit_spec.find('@') else { continue };
            let start_len = &bit_spec[..at_idx];
            let end_sign = &bit_spec[at_idx + 1..];
            let Some((s_str, l_str)) = start_len.split_once('|') else { continue };
            let Ok(start_bit) = s_str.parse::<u16>() else { continue };
            let Ok(bit_len) = l_str.parse::<u8>() else { continue };
            if bit_len == 0 || bit_len > 64 {
                continue;
            }
            let big_endian = end_sign.starts_with('0');
            let signed = end_sign.ends_with('-');

            let Some(open_p) = right.find('(') else { continue };
            let Some(close_p) = right[open_p..].find(')') else { continue };
            let scale_off = &right[open_p + 1..open_p + close_p];
            let Some((sc_str, off_str)) = scale_off.split_once(',') else { continue };
            let scale = sc_str.trim().parse::<f64>().unwrap_or(1.0);
            let offset = off_str.trim().parse::<f64>().unwrap_or(0.0);

            let mut unit = String::new();
            if let Some(q1) = right.find('"') {
                if let Some(q2) = right[q1 + 1..].find('"') {
                    unit = right[q1 + 1..q1 + 1 + q2].to_string();
                }
            }

            if let Some(msg) = db.messages.get_mut(&key) {
                msg.signals.push(DbcSignal {
                    name: sig_name,
                    start_bit,
                    bit_len,
                    big_endian,
                    signed,
                    is_float: false,
                    scale,
                    offset,
                    unit,
                });
            }
        } else if let Some(rest) = line.strip_prefix("SIG_VALTYPE_ ") {
            // Format: SIG_VALTYPE_ <id> <sig_name> : 1;
            let cleaned = rest.trim_end_matches(';').trim();
            let Some((left, right)) = cleaned.split_once(':') else { continue };
            let val_type: u32 = right.trim().parse().unwrap_or(0);
            if val_type != 1 {
                continue;
            }
            let mut l_parts = left.split_whitespace();
            let Some(id_tok) = l_parts.next() else { continue };
            let Some(sig_name) = l_parts.next() else { continue };
            let Some(key) = parse_dbc_id(id_tok) else { continue };
            if let Some(msg) = db.messages.get_mut(&key) {
                for sig in &mut msg.signals {
                    if sig.name == sig_name {
                        sig.is_float = true;
                    }
                }
            }
        }
    }
    db
}

#[derive(Default)]
pub(crate) struct RcanDecoder {
    pub(crate) session_id: Option<u32>,
    pub(crate) last_pkt_seq: Option<u32>,
    pub(crate) pkt_gaps: u64,
    pub(crate) pkt_dups: u64,
    pub(crate) pkt_ooo: u64,
    pub(crate) bad_packets: u64,
}

impl RcanDecoder {
    pub(crate) fn decode(&mut self, bytes: &[u8]) -> Option<Vec<CanFrameRecord>> {
        if bytes.len() < 16 || &bytes[0..4] != b"RCAN" || bytes[4] != 1 {
            self.bad_packets += 1;
            return None;
        }
        let count = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
        let session_id = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let pkt_seq = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

        let mut records = Vec::with_capacity(count.min(64));
        let mut pos = 16usize;
        for _ in 0..count {
            if pos + 20 > bytes.len() {
                self.bad_packets += 1;
                return None;
            }
            let timestamp_us = u64::from_le_bytes(bytes[pos..pos + 8].try_into().ok()?);
            let frame_seq = u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().ok()?);
            let id = u32::from_le_bytes(bytes[pos + 12..pos + 16].try_into().ok()?);
            let bus = bytes[pos + 16];
            let flags = bytes[pos + 17];
            let raw_dlc = bytes[pos + 18];
            let payload_len = bytes[pos + 19] as usize;
            pos += 20;
            if payload_len > 64 || pos + payload_len > bytes.len() {
                self.bad_packets += 1;
                return None;
            }
            let remote = (flags & (1 << 1)) != 0;
            let data = if remote {
                Vec::new()
            } else {
                bytes[pos..pos + payload_len].to_vec()
            };
            pos += payload_len;
            records.push(CanFrameRecord {
                timestamp_us,
                frame_seq,
                id,
                bus,
                extended: (flags & (1 << 0)) != 0,
                remote,
                fd: (flags & (1 << 2)) != 0,
                brs: (flags & (1 << 3)) != 0,
                esi: (flags & (1 << 4)) != 0,
                raw_dlc,
                data,
            });
        }

        if self.session_id != Some(session_id) {
            self.session_id = Some(session_id);
            self.last_pkt_seq = Some(pkt_seq);
        } else if let Some(last) = self.last_pkt_seq {
            if pkt_seq == last {
                self.pkt_dups += 1;
            } else if pkt_seq < last {
                self.pkt_ooo += 1;
            } else {
                if pkt_seq > last + 1 {
                    self.pkt_gaps += (pkt_seq - last - 1) as u64;
                }
                self.last_pkt_seq = Some(pkt_seq);
            }
        }
        Some(records)
    }
}

#[derive(Clone)]
pub(crate) struct CanSummaryRow {
    pub(crate) count: u64,
    pub(crate) last_ts_us: u64,
    pub(crate) period_ms: f64,
    pub(crate) freq_hz: f64,
    pub(crate) last_frame: CanFrameRecord,
    pub(crate) prev_data: Vec<u8>,
    pub(crate) changed_mask: u64,
}

pub(crate) struct CanAnalyzer {
    pub(crate) decoder: RcanDecoder,
    pub(crate) summary: BTreeMap<(u8, bool, u32), CanSummaryRow>,
    pub(crate) trace: VecDeque<CanFrameRecord>,
    pub(crate) signals: Vec<CanSignalSpec>,
    pub(crate) dbc: Option<DbcDatabase>,
    pub(crate) frozen: bool,
    pub(crate) summary_view: bool,
    pub(crate) selected_key: Option<(u8, bool, u32)>,
    pub(crate) total_frames: u64,
    pub(crate) decode_offset: u8,
    pub(crate) decode_type: CanSampleType,
    pub(crate) decode_be: bool,
    pub(crate) decode_scale: f64,
    pub(crate) decode_bit_mode: bool,
    pub(crate) decode_start_bit: u16,
    pub(crate) decode_bit_len: u8,
    pub(crate) decode_signed: bool,
}

impl Default for CanAnalyzer {
    fn default() -> Self {
        Self {
            decoder: RcanDecoder::default(),
            summary: BTreeMap::new(),
            trace: VecDeque::with_capacity(2048),
            signals: Vec::new(),
            dbc: None,
            frozen: false,
            summary_view: true,
            selected_key: None,
            total_frames: 0,
            decode_offset: 0,
            decode_type: CanSampleType::U16,
            decode_be: false,
            decode_scale: 0.1,
            decode_bit_mode: false,
            decode_start_bit: 7,
            decode_bit_len: 12,
            decode_signed: false,
        }
    }
}

impl CanAnalyzer {
    pub(crate) fn ingest_rcan(&mut self, bytes: &[u8]) -> Vec<Vec<(usize, f32)>> {
        let Some(records) = self.decoder.decode(bytes) else {
            return Vec::new();
        };
        let mut batches = Vec::new();
        for rec in records {
            let mut updates = Vec::new();
            self.total_frames += 1;
            for sig in &self.signals {
                if sig.bus == rec.bus && sig.extended == rec.extended && sig.id == rec.id {
                    if let Some(val) = decode_can_signal(&rec, sig) {
                        updates.push((sig.channel, val));
                    }
                }
            }
            if !updates.is_empty() { batches.push(updates); }
            if !self.frozen {
                let key = (rec.bus, rec.extended, rec.id);
                if let Some(row) = self.summary.get_mut(&key) {
                    row.count += 1;
                    if rec.timestamp_us > row.last_ts_us {
                        let dt_ms = (rec.timestamp_us - row.last_ts_us) as f64 / 1000.0;
                        row.period_ms = dt_ms;
                        row.freq_hz = if dt_ms > 0.0 { 1000.0 / dt_ms } else { 0.0 };
                    }
                    let mut mask = 0u64;
                    for (idx, b) in rec.data.iter().enumerate().take(64) {
                        if row.last_frame.data.get(idx) != Some(b) {
                            mask |= 1u64 << idx;
                        }
                    }
                    row.prev_data = std::mem::replace(&mut row.last_frame.data, rec.data.clone());
                    row.last_frame = rec.clone();
                    row.last_ts_us = rec.timestamp_us;
                    row.changed_mask = mask;
                } else {
                    self.summary.insert(
                        key,
                        CanSummaryRow {
                            count: 1,
                            last_ts_us: rec.timestamp_us,
                            period_ms: 0.0,
                            freq_hz: 0.0,
                            prev_data: Vec::new(),
                            last_frame: rec.clone(),
                            changed_mask: 0,
                        },
                    );
                }
                if self.trace.len() >= 2000 {
                    self.trace.pop_front();
                }
                self.trace.push_back(rec);
            }
        }
        batches
    }

    pub(crate) fn add_signal(&mut self, spec: CanSignalSpec) {
        if let Some(existing) = self
            .signals
            .iter_mut()
            .find(|s| s.channel == spec.channel)
        {
            *existing = spec;
        } else {
            self.signals.push(spec);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.summary.clear();
        self.trace.clear();
        self.total_frames = 0;
        self.selected_key = None;
    }

    pub(crate) fn load_dbc_str(&mut self, name: String, content: &str) -> usize {
        let mut db = parse_dbc(content);
        db.source_name = name;
        let count = db.messages.len();
        self.dbc = Some(db);
        count
    }

    pub(crate) fn clear_dbc(&mut self) {
        self.dbc = None;
    }

    pub(crate) fn decode_row_signals(&self, frame: &CanFrameRecord) -> Option<(&str, Vec<(String, f32, String)>)> {
        if frame.remote {
            return None;
        }
        let db = self.dbc.as_ref()?;
        let msg = db.messages.get(&(frame.extended, frame.id))?;
        let mut vals = Vec::with_capacity(msg.signals.len());
        for sig in &msg.signals {
            if let Some(v) = decode_bits_value(
                &frame.data,
                sig.start_bit,
                sig.bit_len,
                sig.big_endian,
                sig.signed,
                sig.is_float,
                sig.scale,
                sig.offset,
            ) {
                vals.push((sig.name.clone(), v, sig.unit.clone()));
            }
        }
        Some((msg.name.as_str(), vals))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_rcan_packet(session: u32, pkt_seq: u32, recs: &[CanFrameRecord]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + recs.len() * 28);
        out.extend_from_slice(b"RCAN");
        out.push(1);
        out.push(0);
        out.extend_from_slice(&(recs.len() as u16).to_le_bytes());
        out.extend_from_slice(&session.to_le_bytes());
        out.extend_from_slice(&pkt_seq.to_le_bytes());
        for r in recs {
            out.extend_from_slice(&r.timestamp_us.to_le_bytes());
            out.extend_from_slice(&r.frame_seq.to_le_bytes());
            out.extend_from_slice(&r.id.to_le_bytes());
            out.push(r.bus);
            let mut flags = 0u8;
            if r.extended { flags |= 1 << 0; }
            if r.remote { flags |= 1 << 1; }
            if r.fd { flags |= 1 << 2; }
            if r.brs { flags |= 1 << 3; }
            if r.esi { flags |= 1 << 4; }
            out.push(flags);
            out.push(r.raw_dlc);
            let plen = if r.remote { 0 } else { r.data.len() as u8 };
            out.push(plen);
            if !r.remote {
                out.extend_from_slice(&r.data);
            }
        }
        out
    }

    #[test]
    fn rcan_decoder_valid_rtr_and_gap_dup_ooo() {
        let mut dec = RcanDecoder::default();
        let rtr = CanFrameRecord {
            timestamp_us: 1000,
            frame_seq: 1,
            id: 0x101,
            bus: 0,
            extended: false,
            remote: true,
            fd: false,
            brs: false,
            esi: false,
            raw_dlc: 8,
            data: vec![],
        };
        let p0 = build_rcan_packet(7, 0, &[rtr.clone()]);
        let p2 = build_rcan_packet(7, 2, &[rtr.clone()]);
        let p1 = build_rcan_packet(7, 1, &[rtr]);

        let d0 = dec.decode(&p0).unwrap();
        assert_eq!(d0.len(), 1);
        assert!(d0[0].remote && d0[0].data.is_empty());

        assert!(dec.decode(&p0).is_some());
        assert_eq!(dec.pkt_dups, 1);

        assert!(dec.decode(&p2).is_some());
        assert_eq!(dec.pkt_gaps, 1);

        assert!(dec.decode(&p1).is_some());
        assert_eq!(dec.pkt_ooo, 1);
    }

    #[test]
    fn can_summary_distinguishes_std_and_ext_same_id_and_highlights_changes() {
        let mut analyzer = CanAnalyzer::default();
        let std1 = CanFrameRecord {
            timestamp_us: 10_000,
            frame_seq: 1,
            id: 0x123,
            bus: 0,
            extended: false,
            remote: false,
            fd: false,
            brs: false,
            esi: false,
            raw_dlc: 4,
            data: vec![0x11, 0x22, 0x33, 0x44],
        };
        let mut std2 = std1.clone();
        std2.timestamp_us = 20_000;
        std2.frame_seq = 2;
        std2.data = vec![0x11, 0xAA, 0x33, 0xBB];

        let mut ext = std1.clone();
        ext.extended = true;
        ext.frame_seq = 3;

        analyzer.ingest_rcan(&build_rcan_packet(1, 0, &[std1, std2, ext]));
        assert_eq!(analyzer.summary.len(), 2);
        let std_row = analyzer.summary.get(&(0, false, 0x123)).unwrap();
        assert_eq!(std_row.count, 2);
        assert!((std_row.period_ms - 10.0).abs() < 1e-6);
        assert_eq!(std_row.changed_mask, (1 << 1) | (1 << 3));
        assert!(analyzer.summary.contains_key(&(0, true, 0x123)));
    }

    #[test]
    fn can_signal_decoder_0x321_d2_04_yields_123_4() {
        let rec = CanFrameRecord {
            timestamp_us: 5000,
            frame_seq: 1,
            id: 0x321,
            bus: 0,
            extended: false,
            remote: false,
            fd: false,
            brs: false,
            esi: false,
            raw_dlc: 2,
            data: vec![0xD2, 0x04],
        };
        let spec = CanSignalSpec {
            name: "Vbus".into(),
            bus: 0,
            id: 0x321,
            extended: false,
            byte_offset: 0,
            sample_type: CanSampleType::U16,
            big_endian: false,
            scale: 0.1,
            offset: 0.0,
            unit: "V".into(),
            channel: 0,
            start_bit: None,
            bit_len: 0,
            signed: false,
            is_float: false,
        };
        let val = decode_can_signal(&rec, &spec).unwrap();
        assert!((val - 123.4).abs() < 1e-4);
        let mut analyzer = CanAnalyzer::default();
        analyzer.add_signal(spec);
        let mut second = rec.clone();
        second.frame_seq += 1;
        second.data[0] += 1;
        let updates = analyzer.ingest_rcan(&build_rcan_packet(1, 1, &[rec,second]));
        assert_eq!(updates.len(),2);
        assert_ne!(updates[0],updates[1]);
    }

    #[test]
    fn mit_bitfield_dbc_decode() {
        let mut analyzer = CanAnalyzer::default();
        let mit_dbc = r#"
BO_ 1312 MIT_FB_520: 8 ACTUATOR
 SG_ ERR : 3|4@0+ (1,0) [0|15] "" Vector__XXX
 SG_ POS : 15|16@0+ (0.0003814755,-12.5) [-12.5|12.5] "rad" Vector__XXX
 SG_ VEL : 31|12@0+ (0.0146520146,-30) [-30|30] "rad/s" Vector__XXX
 SG_ TORQ : 35|12@0+ (0.0048840049,-10) [-10|10] "Nm" Vector__XXX
 SG_ T_MOS : 55|8@0+ (1,0) [0|255] "C" Vector__XXX
 SG_ T_ROT : 63|8@0+ (1,0) [0|255] "C" Vector__XXX

BO_ 1 MIT_CMD_001: 8 HOST
 SG_ P_des : 7|16@0+ (0.0003814755,-12.5) [-12.5|12.5] "rad" Vector__XXX
 SG_ V_des : 23|12@0+ (0.0146520146,-30) [-30|30] "rad/s" Vector__XXX
 SG_ Kp : 27|12@0+ (0.1221001221,0) [0|500] "" Vector__XXX
 SG_ Kd : 47|12@0+ (0.0012210012,0) [0|5] "" Vector__XXX
 SG_ T_ff : 51|12@0+ (0.0048840049,-10) [-10|10] "Nm" Vector__XXX
"#;
        assert_eq!(analyzer.load_dbc_str("mit.dbc".into(), mit_dbc), 2);
        let fb = CanFrameRecord {
            timestamp_us: 1000,
            frame_seq: 1,
            id: 0x520,
            bus: 0,
            extended: false,
            remote: false,
            fd: true,
            brs: true,
            esi: false,
            raw_dlc: 8,
            data: vec![0x11, 0x80, 0x00, 0x80, 0x08, 0x00, 0x22, 0x24],
        };
        let (msg_name, vals) = analyzer.decode_row_signals(&fb).unwrap();
        assert_eq!(msg_name, "MIT_FB_520");
        assert!((vals[0].1 - 1.0).abs() < 1e-4); // ERR=1
        assert!(vals[1].1.abs() < 0.01); // POS ~ 0.0 rad
        assert!(vals[2].1.abs() < 0.02); // VEL ~ 0.0 rad/s
        assert!(vals[3].1.abs() < 0.02); // TORQ ~ 0.0 Nm
        assert!((vals[4].1 - 34.0).abs() < 1e-4); // T_MOS = 0x22 = 34
        assert!((vals[5].1 - 36.0).abs() < 1e-4); // T_ROT = 0x24 = 36

        // Non-zero cross-byte 12-bit check: VEL = 0xABC, TORQ = 0x123
        let fb2 = CanFrameRecord {
            data: vec![0x20, 0xFF, 0xFF, 0xAB, 0xC1, 0x23, 0x30, 0x32],
            ..fb
        };
        let (_, vals2) = analyzer.decode_row_signals(&fb2).unwrap();
        assert!((vals2[1].1 - 12.5).abs() < 0.01); // POS max = +12.5
        let expected_vel = 0xABCu32 as f32 * (60.0 / 4095.0) - 30.0;
        let expected_torq = 0x123u32 as f32 * (20.0 / 4095.0) - 10.0;
        assert!((vals2[2].1 - expected_vel).abs() < 1e-3);
        assert!((vals2[3].1 - expected_torq).abs() < 1e-3);

        // MIT command frame check
        let cmd = CanFrameRecord {
            id: 0x001,
            data: vec![0x80, 0x00, 0x80, 0x04, 0x00, 0x40, 0x08, 0x00],
            ..fb2
        };
        let (cmd_name, cvals) = analyzer.decode_row_signals(&cmd).unwrap();
        assert_eq!(cmd_name, "MIT_CMD_001");
        assert!(cvals[0].1.abs() < 0.01); // P_des ~ 0
        assert!(cvals[1].1.abs() < 0.02); // V_des ~ 0
        assert!((cvals[2].1 - 1024.0 * 500.0 / 4095.0).abs() < 0.1); // Kp
        assert!((cvals[3].1 - 1024.0 * 5.0 / 4095.0).abs() < 0.01); // Kd
        assert!(cvals[4].1.abs() < 0.02); // T_ff ~ 0
    }

    #[test]
    fn signed_be_and_float_ext_dbc_parser() {
        let mut analyzer = CanAnalyzer::default();
        let servo_dbc = r#"
BO_ 513 SERVO_FB_201: 8 SERVO
 SG_ ANGLE : 7|16@0+ (0.0439453125,0) [0|360] "deg" Vector__XXX
 SG_ SPEED : 23|16@0- (1,0) [-32768|32767] "rpm" Vector__XXX
 SG_ CURRENT : 39|16@0- (0.0012207031,0) [-20|20] "A" Vector__XXX
 SG_ TEMP : 55|8@0+ (1,0) [0|255] "C" Vector__XXX
"#;
        assert_eq!(analyzer.load_dbc_str("servo.dbc".into(), servo_dbc), 1);
        let servo = CanFrameRecord {
            timestamp_us: 2000,
            frame_seq: 1,
            id: 0x201,
            bus: 0,
            extended: false,
            remote: false,
            fd: false,
            brs: false,
            esi: false,
            raw_dlc: 8,
            data: vec![0x10, 0x00, 0xFF, 0x9C, 0xFC, 0x18, 0x2D, 0x00],
        };
        let (_, vals) = analyzer.decode_row_signals(&servo).unwrap();
        assert!((vals[0].1 - 180.0).abs() < 0.1); // 0x1000 = 4096 -> 180 deg
        assert!((vals[1].1 - (-100.0)).abs() < 1e-4); // 0xFF9C = -100 rpm
        assert!((vals[2].1 - (-1000.0 * 20.0 / 16384.0)).abs() < 1e-3);
        assert!((vals[3].1 - 45.0).abs() < 1e-4); // 0x2D = 45 C

        let dbc_text = r#"
VERSION ""
BO_ 1312 MIT_FB_520: 8 ACTUATOR
 SG_ POS : 15|16@0+ (0.0003814755,-12.5) [-12.5|12.5] "rad" Vector__XXX
 SG_ TEMP_F : 32|32@1- (1,0) [-100|200] "C" Vector__XXX

BO_ 2147483904 EXT_NODE: 8 MCU
 SG_ SPD : 0|16@1- (0.1,0) [-3276.8|3276.7] "rpm" Vector__XXX

SIG_VALTYPE_ 1312 TEMP_F : 1;
"#;
        let n = analyzer.load_dbc_str("test.dbc".into(), dbc_text);
        assert_eq!(n, 2);
        let f_std = CanFrameRecord {
            id: 1312,
            data: [
                0x00, 0x80, 0x00, 0x00,
                42.5f32.to_le_bytes()[0],
                42.5f32.to_le_bytes()[1],
                42.5f32.to_le_bytes()[2],
                42.5f32.to_le_bytes()[3],
            ]
            .to_vec(),
            ..servo
        };
        let (mname, svals) = analyzer.decode_row_signals(&f_std).unwrap();
        assert_eq!(mname, "MIT_FB_520");
        assert!(svals[0].1.abs() < 0.01);
        assert!((svals[1].1 - 42.5).abs() < 1e-4);

        let f_ext = CanFrameRecord {
            id: 0x100,
            extended: true,
            data: vec![0x9C, 0xFF, 0, 0, 0, 0, 0, 0],
            ..servo
        };
        let (ename, evals) = analyzer.decode_row_signals(&f_ext).unwrap();
        assert_eq!(ename, "EXT_NODE");
        assert!((evals[0].1 - (-10.0)).abs() < 1e-4);
    }
}
