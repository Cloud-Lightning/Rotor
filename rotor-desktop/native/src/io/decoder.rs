use super::Protocol;

const MAGIC: &[u8] = &[0xa5, 0x5a];
const MAX_LINE: usize = 4096;
const MAX_FLOAT_BYTES: usize = 32 * 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoLock {
    None,
    A55a,
}

pub(super) struct Decoder {
    protocol: Protocol,
    pending: Vec<u8>,
    overlong: bool,
    auto_lock: AutoLock,
    auto_misses: u8,
}

impl Decoder {
    pub(super) fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            pending: Vec::with_capacity(256),
            overlong: false,
            auto_lock: AutoLock::None,
            auto_misses: 0,
        }
    }

    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        mut line: impl FnMut(String),
        mut sample: impl FnMut(Vec<f32>),
    ) {
        for &byte in bytes {
            if self.pending.len() == MAX_LINE {
                // Keep potential split magic and float terminators, never the
                // trailing digits of an overlong text row as a fresh sample.
                self.pending.drain(..MAX_LINE - 3);
                self.overlong = true;
            }
            self.pending.push(byte);
            if self.protocol == Protocol::Txt {
                if byte == b'\n' {
                    if !self.overlong {
                        self.text_line(&mut line, &mut sample);
                    }
                    self.reset();
                }
                continue;
            }

            if self.protocol == Protocol::A55a || self.protocol == Protocol::Auto {
                if self.pending.ends_with(MAGIC) && self.pending.len() > 2 && !self.pending.starts_with(MAGIC) {
                    let prefix = &self.pending[..self.pending.len() - 2];
                    if self.protocol == Protocol::A55a
                        || self.overlong
                        || prefix.len() > MAX_FLOAT_BYTES
                        || (prefix.ends_with(b"\n") && prefix.iter().all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace()))
                    {
                        self.pending.truncate(2);
                        self.pending.copy_from_slice(MAGIC);
                        self.overlong = false;
                    }
                }
                if self.pending.starts_with(MAGIC) {
                    if self.pending.len() < 6 {
                        continue;
                    }
                    let count = self.pending[2] as usize;
                    let length = u16::from_le_bytes([self.pending[4], self.pending[5]]) as usize;
                    if (1..=32).contains(&count) && count * 4 == length {
                        if self.pending.len() < length + 7 {
                            continue;
                        }
                        let checksum = self.pending[2..6+length].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
                        if checksum == self.pending[6+length] {
                            if let Some(data) = unpack(&self.pending[6..6+length], false) {
                                if self.protocol == Protocol::Auto {
                                    self.auto_lock = AutoLock::A55a;
                                    self.auto_misses = 0;
                                }
                                sample(data);
                            } else {
                                self.note_auto_miss();
                            }
                            self.reset();
                        } else {
                            self.note_auto_miss();
                            self.resync();
                        }
                        continue;
                    } else if self.protocol == Protocol::A55a {
                        self.resync();
                        continue;
                    } else if self.protocol == Protocol::Auto && self.auto_lock == AutoLock::A55a {
                        self.note_auto_miss();
                        self.resync();
                        continue;
                    }
                }
            }

            if byte == b'\n' && !self.overlong && !self.pending.starts_with(MAGIC) {
                self.text_line(&mut line, &mut sample);
                self.reset();
            }
        }
    }

    fn note_auto_miss(&mut self) {
        if self.protocol == Protocol::Auto && self.auto_lock != AutoLock::None {
            self.auto_misses = self.auto_misses.saturating_add(1);
            if self.auto_misses >= 2 {
                self.auto_lock = AutoLock::None;
                self.auto_misses = 0;
            }
        }
    }

    fn reset(&mut self) {
        self.pending.clear();
        self.overlong = false;
    }

    fn resync(&mut self) {
        let next = self.pending[1..].windows(2).position(|p| p == MAGIC);
        let keep = usize::from(self.pending.last() == Some(&MAGIC[0]));
        let offset = next.map_or(self.pending.len() - keep, |pos| pos + 1);
        self.pending.drain(..offset);
        self.overlong = false;
    }

    fn text_line(&self, line: &mut impl FnMut(String), sample: &mut impl FnMut(Vec<f32>)) {
        if let Some(status) = motor_line(&self.pending) {
            line(status.to_owned());
            return;
        }
        let Ok(text) = std::str::from_utf8(&self.pending) else { return };
        let mut values = Vec::with_capacity(4);
        for field in text.trim().split(',') {
            if values.len() == 32 { return; }
            let number = field.rsplit(':').next().unwrap_or("").trim();
            let Ok(value) = number.parse::<f32>() else { return };
            if !value.is_finite() { return; }
            values.push(value);
        }
        if !values.is_empty() { sample(values); }
    }
}

fn motor_line(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() || text.chars().any(|c| c.is_control() && c != '\t') {
        return None;
    }
    if text.starts_with('{') && text.ends_with('}') {
        return Some(text);
    }
    match text.split(':').next()? {
        "OK" | "ERROR" | "STATUS" | "INFO" | "CAN_STATUS" | "MODE" | "ZERO_STATUS"
        | "PARAM" | "PARAM_VALUE" | "PARAMS" | "PARAM_READ" | "FOC_STATUS" | "CAN_RX"
        | "MUSIC" | "MUSIC_STATUS" | "MONITOR" | "WAVE" | "FDCAN_RX" | "FDCAN_TX"
        | "CAN_TX" | "FDCAN_STATUS" | "FIRMWARE_INFO" | "MOTOR_STATUS" | "PARAM_SET"
        | "SET_PARAM" | "GET_PARAM" => Some(text),
        _ => None,
    }
}

fn unpack(payload: &[u8], legacy: bool) -> Option<Vec<f32>> {
    if payload.is_empty() || payload.len() > MAX_FLOAT_BYTES || payload.len() % 4 != 0 {
        return None;
    }
    let mut values = Vec::with_capacity(payload.len()/4);
    for bytes in payload.chunks_exact(4) {
        let value = f32::from_le_bytes(bytes.try_into().ok()?);
        if !value.is_finite() || (legacy && value.abs() > 1e9) {
            return None;
        }
        values.push(value);
    }
    Some(values)
}
