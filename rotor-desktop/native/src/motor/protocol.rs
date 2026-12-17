use super::*;

#[derive(Default)]
pub(super) struct Fields {
    pub(super) kind: String,
    map: BTreeMap<String, String>,
}

pub(super) fn integer(text: &str) -> Option<u32> {
    let t = text.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(v) => u32::from_str_radix(v, 16).ok(),
        None => t.parse().ok(),
    }
}
pub(super) fn boolean(text: &str) -> Option<bool> {
    match text.trim().to_ascii_uppercase().as_str() {
        "1" | "TRUE" | "YES" | "Y" | "ON" | "SUPPORTED" | "ENABLED" => Some(true),
        "0" | "FALSE" | "NO" | "N" | "OFF" | "UNSUPPORTED" | "DISABLED" => Some(false),
        _ => None,
    }
}
impl Fields {
    pub(super) fn parse(line: &str) -> Option<Self> {
        let mut f = Self::default();
        let line = line.trim();
        if line.starts_with('{') {
            let data = serde_json::from_str::<serde_json::Value>(line).ok()?;
            for (key, v) in data.as_object()? {
                let text = match v {
                    serde_json::Value::Array(a) => a
                        .iter()
                        .filter_map(|n| n.as_str())
                        .collect::<Vec<_>>()
                        .join("|"),
                    serde_json::Value::String(s) => s.to_owned(),
                    serde_json::Value::Null => String::new(),
                    _ => v.to_string(),
                };
                f.map.insert(key.to_ascii_uppercase(), text);
            }
            f.kind = f.map.remove("TYPE")?.to_ascii_uppercase();
        } else {
            let (kind, body) = line.split_once(':')?;
            f.kind = kind.trim().to_ascii_uppercase();
            let mut last = String::new();
            for chunk in body.split(',') {
                for part in chunk.split_whitespace() {
                    if let Some((k, v)) = part.split_once('=') {
                        last = k.to_ascii_uppercase();
                        f.map.insert(last.clone(), v.to_owned());
                    } else {
                        if last.is_empty() {
                            last = "MESSAGE".into();
                        }
                        let value = f.map.entry(last.clone()).or_default();
                        if !value.is_empty() {
                            value.push(' ');
                        }
                        value.push_str(part);
                    }
                }
            }
        }
        Some(f)
    }
    pub(super) fn get(&self, keys: &str) -> Option<&str> {
        keys.split('|')
            .find_map(|k| self.map.get(k).map(String::as_str))
    }
    pub(super) fn message(&self) -> &str {
        self.get("MESSAGE|MSG").unwrap_or("")
    }
    pub(super) fn int(&self, keys: &str) -> Option<u32> {
        self.get(keys).and_then(integer)
    }
    pub(super) fn flag(&self, keys: &str) -> Option<bool> {
        self.get(keys).and_then(boolean)
    }
    fn parameter(&self) -> (Option<usize>, Option<&str>) {
        for (i, key) in PARAMS.iter().enumerate() {
            if let Some(s) = self.map.get(&key.to_ascii_uppercase()) {
                return (Some(i), Some(s));
            }
        }
        let text=self.get("NAME|PARAM|PARAM_NAME|N|PARAM_SET|SET_PARAM|PARAM_GET|GET_PARAM|PARAM_READ|MESSAGE|MSG").unwrap_or("");
        let explicit = self.get("VALUE|VAL|V");
        for part in text.split_whitespace() {
            let mut fields = part.split([':', '=']);
            while let Some(field) = fields.next() {
                if let Some(i) = PARAMS.iter().position(|k| k.eq_ignore_ascii_case(field)) {
                    return (Some(i), explicit.or_else(|| fields.next()));
                }
            }
        }
        (None, explicit)
    }
}

fn capabilities(text: &str) -> [bool; 21] {
    let mut result = [false; 21];
    for item in text.split(|c: char| c.is_whitespace() || "|;,/\\".contains(c)) {
        let name = item.to_ascii_uppercase().replace('-', "_");
        match name.as_str() {
            "ALL" | "*" => result.fill(true),
            "TARGET" | "TARGETS" | "TARGET_PARAM" | "TARGET_PARAMS" => result[..6].fill(true),
            "PID" | "PIDS" | "PID_PARAM" | "PID_PARAMS" => result[6..].fill(true),
            _ => {
                if let Some(i) = PARAMS.iter().position(|k| k.eq_ignore_ascii_case(&name)) {
                    result[i] = true;
                }
                let compact = name.replace('_', "");
                let key = compact.trim_end_matches("PID").trim_end_matches("LOOP");
                for (i, label) in LOOPS.iter().enumerate() {
                    if label.eq_ignore_ascii_case(key) || (i < 2 && key == "CURRENT") {
                        result[group(None, Some(i))].fill(true);
                    }
                }
            }
        }
    }
    result
}

impl Motor {
    fn info(&mut self, f: &Fields) {
        self.info_seq = self.info_seq.wrapping_add(1);
        for keys in [
            "NAME|DEVICE|DEVICENAME",
            "VER|VERSION",
            "DATE|BUILD_DATE|BUILDDATE",
            "TIME|BUILD_TIME|BUILDTIME",
            "HASH|GIT_HASH|GITHASH",
            "FLASH|FLASH_SIZE",
            "RAM|RAM_SIZE",
        ] {
            if let Some(v) = f.get(keys) {
                self.info
                    .insert(keys.split('|').next().unwrap().into(), v.into());
            }
        }
        if let Some(id) = f.int("CAN_ID|CANID") {
            self.set_id(id);
        }
        if let Some(v) = f.flag("GET_PARAM|PARAM_READ|PARAM_READ_SUPPORTED|PARAM_QUERY") {
            self.readable = Some(v);
        } else if let Some(caps) = f.get("CAPS|CAPABILITIES|FEATURES") {
            let s = caps.to_ascii_uppercase();
            if s.contains("GET_PARAM") || s.contains("PARAM_READ") {
                self.readable = Some(
                    !["NO_GET_PARAM", "GET_PARAM=0", "PARAM_READ=0"]
                        .iter()
                        .any(|x| s.contains(x)),
                );
            }
        }
        // PARAM_WRITE supplements the G431 whitelist. Older firmware omits this field.
        for key in [
            "PARAM_WRITE",
            "PARAM_WRITES",
            "PARAM_WRITE_SUPPORTED",
            "WRITABLE_PARAMS",
            "WRITE_PARAMS",
            "SET_PARAM_SUPPORTED",
        ] {
            if let Some(text) = f.get(key) {
                for (slot, v) in self.declared.iter_mut().zip(capabilities(text)) {
                    *slot |= v;
                }
            }
        }
    }
    fn status(&mut self, f: &Fields) -> Option<Vec<f32>> {
        if f.get("M|MODE").is_some() {
            self.feedback(f.int("M|MODE"));
        }
        if let Some(v) = f.flag("EN|ENABLE|ENABLED") {
            self.enabled = v;
            if v {
                self.starting = None;
            }
        }
        if f.get("E|ERROR|ERROR_CODE").is_some() {
            self.error = f.int("E|ERROR|ERROR_CODE").unwrap_or(u32::MAX);
        }
        let packed = f.kind == "STATUS";
        let scale = if packed { 1000.0 } else { 1.0 };
        let val = |keys: &str| f.get(keys).map_or(Some(0.0), number);
        let ia = val("IA")? / scale;
        let ib = val("IB")? / scale;
        let ic = val("IC")? / scale;
        let t = match f.get("T|TORQUE") {
            Some(t) => number(t)? / scale,
            None => ia.hypot(ib).hypot(ic),
        };
        let frame = [
            ia,
            ib,
            ic,
            val("V|VELOCITY")? / scale,
            val("VB|VBUS")? / if packed { 100.0 } else { 1.0 },
            t,
            val("P|POSITION")? / scale,
            val("TEMP|NTC|TEMPERATURE")?,
            val("ENC|ENCODER|ENCODERRAW|ENCODER_RAW")?,
        ]
        .map(|v| v as f32);
        if frame.iter().any(|v| !v.is_finite()) {
            return None;
        }
        self.sample = Some(frame);
        Some(frame.to_vec())
    }
    fn param_response(&mut self, f: &Fields, write: bool) {
        let (key, value) = f.parameter();
        let pos = self
            .requests
            .iter()
            .position(|r| key.map_or(r.write == write, |i| i == r.index));
        let pending = pos.and_then(|i| self.requests.remove(i));
        let Some(index) = key.or_else(|| pending.as_ref().map(|r| r.index)) else {
            return;
        };
        let p = &mut self.params[index];
        if !write {
            self.readable = Some(true);
        }
        if let Some(v) = value {
            if let Some(n) = number(v) {
                p.device = Some(n);
                p.state = if write { "已确认" } else { "已读取" }.into();
            } else {
                p.state = if v.is_empty() {
                    "空应答"
                } else {
                    "无效应答"
                }
                .into();
            }
        } else if write && pending.is_some_and(|r| r.write) {
            p.state = "已应答".into();
            if self.readable != Some(false) {
                p.verify = Some(Instant::now() + Duration::from_millis(150));
            }
        } else {
            p.state = "空应答".into();
        }
    }
    fn error_response(&mut self, f: &Fields) {
        let msg = f.message().to_ascii_uppercase();
        self.notice(format!("设备错误  {msg}"));
        self.pending_id = None;
        if self.wave_busy()
            && (msg.contains("WAVE")
                || msg.contains("MONITOR")
                || matches!(
                    msg.as_str(),
                    "UNKNOWN_COMMAND" | "BUSY" | "REJECTED" | "INVALID_COMMAND"
                ))
        {
            self.wave_state = WaveState::Failed(msg.clone());
        }
        if matches!(msg.as_str(), "UNKNOWN_COMMAND" | "GET_PARAM_UNSUPPORTED") {
            if self.requests.iter().any(|r| !r.write) {
                self.readable = Some(false);
                self.requests.retain(|r| {
                    if !r.write {
                        self.params[r.index].state = "不可回读".into();
                    }
                    r.write
                });
            }
            return;
        }
        let (name, _) = f.parameter();
        let pos = match name {
            Some(index) => self.requests.iter().position(|r| r.index == index),
            None if msg == "UNKNOWN_PARAM" => {
                self.requests.iter().position(|r| r.write).or(Some(0))
            }
            None => None,
        };
        if let Some(r) = pos.and_then(|i| self.requests.remove(i)) {
            self.params[r.index].state = if r.write {
                format!("失败  {msg}")
            } else {
                "不可回读".into()
            };
        }
    }
    fn ack(&mut self, f: &Fields) {
        if f.get("MODE_SET").is_some() {
            self.feedback(f.int("MODE_SET"));
        }
        if let Some(v) = f.int("CAN_ID_SAVED") {
            self.set_id(v);
        }
        if let Some(v) = f.int("ZERO_SAVED") {
            self.info.insert("MECH".into(), v.to_string());
        }
        if let Some(v) = f.int("USER_ZERO_SAVED") {
            self.info.insert("USER".into(), v.to_string());
        }
        match f.message() {
            "MONITOR_STARTED" | "WAVE_STARTED" | "WAVE_RAW_STARTED" => {
                self.wave_state = WaveState::Active;
            }
            "MONITOR_STOPPED" | "WAVE_STOPPED" => {
                self.wave_state = WaveState::Idle;
            }
            "FOC_STARTED" => {
                self.enabled = true;
                self.starting = None;
            }
            "FOC_STOPPED" => {
                self.enabled = false;
                self.starting = None;
            }
            _ if f.message().contains("PARAM")
                || f.get("PARAM_SET|SET_PARAM|PARAM_GET|GET_PARAM|PARAM_READ")
                    .is_some()
                || f.parameter().0.is_some() =>
            {
                let read = f.get("PARAM_GET|GET_PARAM|PARAM_READ").is_some()
                    || f.message().contains("GET_PARAM");
                self.param_response(f, !read);
            }
            _ => {}
        }
    }
    pub(super) fn process(&mut self, f: &Fields) -> Option<Vec<f32>> {
        match f.kind.as_str() {
            "INFO" | "FIRMWARE_INFO" => self.info(f),
            "STATUS" | "MOTOR_STATUS" | "FOC_STATUS" => return self.status(f),
            "MODE" => self.feedback(f.int("VALUE|M|MODE|MESSAGE")),
            "CAN_STATUS" | "FDCAN_STATUS" => {
                if let Some(id) = f.int("ID|MOTOR_ID|CAN_ID|CANID") {
                    self.set_id(id);
                }
                self.can.update(f, false);
            }
            "CAN_RX" | "CAN_TX" | "FDCAN_RX" | "FDCAN_TX" => self.can.update(f, true),
            "ZERO_STATUS" => {
                if let Some(n) = f.int("MECH|ZEROPOINT") {
                    self.info.insert("MECH".into(), n.to_string());
                }
                if f.flag("USER_VALID|USERVALID|USER_ZERO_VALID") == Some(true) {
                    if let Some(n) = f.int("USER|USERZERO") {
                        self.info.insert("USER".into(), n.to_string());
                    }
                } else {
                    self.info.insert("USER".into(), "未设置".into());
                }
            }
            "PARAM" | "PARAM_VALUE" | "GET_PARAM" | "PARAM_READ" => self.param_response(f, false),
            "PARAM_SET" | "SET_PARAM" => self.param_response(f, true),
            "OK" => self.ack(f),
            "ERROR" => self.error_response(f),
            _ => {}
        }
        None
    }
}
