use super::Event;
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct Batch {
    first: u64,
    elapsed: Duration,
    samples: Vec<Vec<f32>>,
}

struct Sink {
    can: bool,
    queue: Sender<Batch>,
    start: Instant,
    next: u64,
}

#[derive(Clone, Default)]
pub(super) struct Capture {
    sink: Arc<Mutex<Option<Sink>>>,
    dropped: Arc<AtomicU64>,
}

impl Capture {
    pub(super) fn append(&self, frames: &[Vec<f32>]) {
        self.append_source(frames,false);
    }

    pub(super) fn append_can(&self, values:&[f32]) {
        if !values.is_empty() && values.iter().all(|v|v.is_finite()) {
            self.append_source(&[values.to_vec()],true);
        }
    }

    fn append_source(&self, frames:&[Vec<f32>],can:bool) {
        let mut guard = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sink) = guard.as_mut() else { return };
        if sink.can != can {return}
        let elapsed = sink.start.elapsed();
        for samples in frames.chunks(256) {
            let first = sink.next;
            let count = samples.len() as u64;
            sink.next += count;
            if sink.queue.is_full() || sink.queue.try_send(Batch {
                first, elapsed, samples: samples.to_vec(),
            }).is_err() {
                self.dropped.fetch_add(count, Ordering::Relaxed);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Recorder {
    pub(super) capture: Capture,
    pub(super) writer: Option<JoinHandle<Result<u64>>>,
}

impl Recorder {
    pub(super) fn active(&self) -> bool { self.writer.is_some() }

    pub(super) fn start(&mut self, path: PathBuf, names: &[String],can:bool) -> Result<()> {
        ensure!(!self.active(), "录制尚未结束");
        let mut file = File::create_new(&path).with_context(|| format!("无法新建 {}", path.display()))?;
        file.write_all(b"\xef\xbb\xbf")?;
        let mut header = vec!["frame".to_owned(), "batch_ms".to_owned(), "channels".to_owned()];
        for i in 0..32 {
            let title = format!("CH{}", i+1);
            match names.get(i).filter(|name| !name.is_empty() && **name != title) {
                Some(name) => header.push(format!("{title} {name}")),
                None => header.push(title),
            }
        }
        let (queue, receiver) = bounded(64);
        self.writer = Some(thread::Builder::new().name("Rotor CSV".into())
            .spawn(move || write_rows(file, header, receiver))?);
        self.capture.dropped.store(0, Ordering::Relaxed);
        *self.capture.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sink { can, queue, start: Instant::now(), next: 1 });
        Ok(())
    }

    pub(super) fn stop(&mut self) { self.capture.sink.lock().unwrap_or_else(|e| e.into_inner()).take(); }

    pub(super) fn stop_and_drain(&mut self) -> Option<String> {
        self.stop();
        let writer = self.writer.take()?;
        match writer.join() {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(format!("写入 CSV 失败 · {e:#}")),
            Err(_) => Some("录制线程异常退出".into()),
        }
    }

    pub(super) fn drops(&self) -> u64 { self.capture.dropped.load(Ordering::Relaxed) }

    pub(super) fn finished(&mut self) -> Option<String> {
        if !self.writer.as_ref()?.is_finished() { return None; }
        self.stop();
        let result = self.writer.take()?.join();
        Some(match result {
            Ok(Ok(saved)) => format!("已保存 {saved} 帧，漏记 {} 帧", self.drops()),
            Ok(Err(e)) => format!("写入 CSV 失败 · {e:#}"),
            Err(_) => "录制线程异常退出".into(),
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
        if let Some(writer) = self.writer.take() { let _ = writer.join(); }
    }
}

struct RawChunk {
    elapsed_us: u64,
    bytes: Vec<u8>,
}

struct RawSink {
    queue: Sender<RawChunk>,
    start: Instant,
}

#[derive(Clone, Default)]
pub(super) struct RawCapture {
    sink: Arc<Mutex<Option<RawSink>>>,
    dropped_bytes: Arc<AtomicU64>,
}

impl RawCapture {
    pub(super) fn append(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut guard = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sink) = guard.as_mut() else { return };
        let elapsed_us = sink.start.elapsed().as_micros() as u64;
        if sink.queue.is_full()
            || sink
                .queue
                .try_send(RawChunk {
                    elapsed_us,
                    bytes: bytes.to_vec(),
                })
                .is_err()
        {
            self.dropped_bytes
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
pub(super) struct RawRecorder {
    pub(super) capture: RawCapture,
    pub(super) writer: Option<JoinHandle<Result<u64>>>,
}

impl RawRecorder {
    pub(super) fn active(&self) -> bool {
        self.writer.is_some()
    }

    pub(super) fn start(&mut self, path: PathBuf) -> Result<()> {
        ensure!(!self.active(), "原始录制尚未结束");
        let idx_path = PathBuf::from(format!("{}.idx", path.display()));
        let bin = File::create_new(&path)
            .with_context(|| format!("无法新建 {}", path.display()))?;
        let idx = File::create_new(&idx_path)
            .with_context(|| format!("无法新建 {}", idx_path.display()))?;
        let (queue, receiver) = bounded(128);
        self.writer = Some(
            thread::Builder::new()
                .name("Rotor RAW".into())
                .spawn(move || write_raw_chunks(bin, idx, receiver))?,
        );
        self.capture.dropped_bytes.store(0, Ordering::Relaxed);
        *self.capture.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(RawSink {
            queue,
            start: Instant::now(),
        });
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        self.capture
            .sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    pub(super) fn stop_and_drain(&mut self) -> Option<String> {
        self.stop();
        let writer = self.writer.take()?;
        match writer.join() {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(format!("写入 RAW 失败 · {e:#}")),
            Err(_) => Some("RAW 录制线程异常退出".into()),
        }
    }

    pub(super) fn drops(&self) -> u64 {
        self.capture.dropped_bytes.load(Ordering::Relaxed)
    }

    pub(super) fn finished(&mut self) -> Option<String> {
        if !self.writer.as_ref()?.is_finished() {
            return None;
        }
        self.stop();
        let result = self.writer.take()?.join();
        Some(match result {
            Ok(Ok(saved)) => format!("RAW 已保存 {saved} 字节，漏记 {} 字节", self.drops()),
            Ok(Err(e)) => format!("写入 RAW 失败 · {e:#}"),
            Err(_) => "RAW 录制线程异常退出".into(),
        })
    }
}

impl Drop for RawRecorder {
    fn drop(&mut self) {
        self.stop();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn write_raw_chunks(bin_file: File, idx_file: File, rx: Receiver<RawChunk>) -> Result<u64> {
    let mut bin = BufWriter::with_capacity(65536, bin_file);
    let mut idx = BufWriter::with_capacity(16384, idx_file);
    writeln!(idx, "offset,len,elapsed_us")?;
    let mut flush = Instant::now();
    let mut offset = 0u64;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                bin.write_all(&chunk.bytes)?;
                writeln!(idx, "{offset},{},{}", chunk.bytes.len(), chunk.elapsed_us)?;
                offset += chunk.bytes.len() as u64;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if flush.elapsed() >= Duration::from_secs(1) {
            bin.flush()?;
            idx.flush()?;
            flush = Instant::now();
        }
    }
    bin.flush()?;
    idx.flush()?;
    Ok(offset)
}

fn write_rows(file: File, header: Vec<String>, rx: Receiver<Batch>) -> Result<u64> {
    let mut csv = csv::WriterBuilder::new()
        .flexible(true)
        .buffer_capacity(131072)
        .terminator(csv::Terminator::CRLF)
        .from_writer(file);
    csv.write_record(header)?;
    let mut flush = Instant::now();
    let mut saved = 0;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(batch) => {
                let elapsed = format!("{:.3}", batch.elapsed.as_secs_f64() * 1000.);
                for (i, values) in batch.samples.into_iter().enumerate() {
                    csv.serialize((batch.first + i as u64, &elapsed, values.len(), values))?;
                    saved += 1;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if flush.elapsed() >= Duration::from_secs(1) {
            csv.flush()?;
            flush = Instant::now();
        }
    }
    csv.flush()?;
    Ok(saved)
}

pub(super) struct Replay {
    rows: csv::StringRecordsIntoIter<File>,
    next: Option<(f64, Vec<f32>)>,
    first_ms: f64,
    start: Instant,
    paused: Option<Instant>,
    previous: f64,
}

impl Replay {
    pub(super) fn open(path: PathBuf) -> Result<Self> {
        let mut reader = csv::ReaderBuilder::new().flexible(true).from_path(path)?;
        let header = reader.headers()?;
        ensure!(header.iter().take(3).eq(["frame", "batch_ms", "channels"]), "请选择小转记录的 CSV");
        let mut replay = Self {
            rows: reader.into_records(),
            next: None,
            first_ms: 0.,
            start: Instant::now(),
            paused: None,
            previous: 0.,
        };
        replay.advance()?;
        replay.first_ms = replay.next.as_ref().context("记录为空")?.0;
        replay.start = Instant::now();
        Ok(replay)
    }

    fn advance(&mut self) -> Result<()> {
        let Some(row) = self.rows.next() else {
            self.next = None;
            return Ok(());
        };
        let row = row?;
        let line = row.position().map_or(0, csv::Position::line);
        ensure!((4..=35).contains(&row.len()), "第 {line} 行字段数无效");
        let time = row[1].trim().parse::<f64>().with_context(|| format!("第 {line} 行时间无效"))?;
        let count = row[2].trim().parse::<usize>().with_context(|| format!("第 {line} 行通道数无效"))?;
        ensure!(count == row.len() - 3 && time.is_finite() && time >= self.previous, "第 {line} 行数据无效");
        let values: Vec<f32> = row.iter().skip(3)
            .map(|field| field.trim().parse::<f32>())
            .collect::<Result<_,_>>()
            .with_context(|| format!("第 {line} 行包含无效数值"))?;
        ensure!(values.iter().all(|v| v.is_finite()), "第 {line} 行数值超出范围");
        self.previous = time;
        self.next = Some((time, values));
        Ok(())
    }

    pub(super) fn pause(&mut self, paused: bool) {
        if paused {
            self.paused.get_or_insert_with(Instant::now);
        } else if let Some(start) = self.paused.take() {
            self.start += start.elapsed();
        }
    }

    pub(super) fn poll(&mut self) -> Result<Option<Event>> {
        if self.paused.is_some() { return Ok(None); }
        if self.next.is_none() { return Ok(Some(Event::ReplayDone)); }
        let now = self.first_ms + self.start.elapsed().as_secs_f64() * 1000.;
        let mut samples = Vec::new();
        while samples.len() < 512 && self.next.as_ref().is_some_and(|s| s.0 <= now) {
            let Some((_, values)) = self.next.take() else { break };
            samples.push(values);
            self.advance()?;
        }
        Ok((!samples.is_empty()).then_some(Event::Samples(samples, Instant::now())))
    }
}
