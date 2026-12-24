#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use rustos_web_client::{
    ConnectState, Connection, DownloadFile, DownloadInfo, Downloads, ReadStatus, SinkError,
    Transport, TransportError, WriteStatus,
};

#[derive(Clone, Debug)]
pub enum ConnectStep {
    Pending,
    Connected,
    Error(TransportError),
}

#[derive(Clone, Debug)]
pub enum ReadStep {
    Data(Vec<u8>),
    WouldBlock,
    Eof,
    Error(TransportError),
}

pub struct Script {
    pub host: String,
    pub port: u16,
    pub connect: VecDeque<ConnectStep>,
    pub reads: VecDeque<ReadStep>,
    pub write_blocks: VecDeque<bool>,
    pub write_limit: usize,
}

impl Script {
    pub fn new(host: &str, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            connect: VecDeque::from([ConnectStep::Connected]),
            reads: VecDeque::new(),
            write_blocks: VecDeque::new(),
            write_limit: usize::MAX,
        }
    }

    pub fn response(mut self, bytes: &[u8]) -> Self {
        for chunk in bytes.chunks(7) {
            self.reads.push_back(ReadStep::Data(chunk.to_vec()));
            self.reads.push_back(ReadStep::WouldBlock);
        }
        self.reads.push_back(ReadStep::Eof);
        self
    }

    pub fn reads(mut self, steps: impl IntoIterator<Item = ReadStep>) -> Self {
        self.reads.extend(steps);
        self
    }

    pub fn connect(mut self, steps: impl IntoIterator<Item = ConnectStep>) -> Self {
        self.connect = steps.into_iter().collect();
        self
    }
}

#[derive(Default)]
pub struct ConnLog {
    pub host: String,
    pub port: u16,
    pub written: Vec<u8>,
    pub closed: bool,
    pub aborted: bool,
}

pub struct MockTransport {
    scripts: VecDeque<Script>,
    pub logs: Vec<Arc<Mutex<ConnLog>>>,
    pub open_calls: usize,
}

impl MockTransport {
    pub fn new(scripts: impl IntoIterator<Item = Script>) -> Self {
        Self {
            scripts: scripts.into_iter().collect(),
            logs: Vec::new(),
            open_calls: 0,
        }
    }

    pub fn written(&self, index: usize) -> Vec<u8> {
        self.logs[index].lock().unwrap().written.clone()
    }

    pub fn closed(&self, index: usize) -> bool {
        self.logs[index].lock().unwrap().closed
    }

    pub fn aborted(&self, index: usize) -> bool {
        self.logs[index].lock().unwrap().aborted
    }
}

impl Transport for MockTransport {
    type Connection = MockConnection;

    fn open(
        &mut self,
        host: &str,
        port: u16,
        _now_ms: u64,
    ) -> Result<Self::Connection, TransportError> {
        self.open_calls += 1;
        let Some(script) = self.scripts.pop_front() else {
            return Err(TransportError::Io("unexpected open".into()));
        };
        if script.host != host || script.port != port {
            return Err(TransportError::Io(format!(
                "unexpected destination {host}:{port}, wanted {}:{}",
                script.host, script.port
            )));
        }
        let log = Arc::new(Mutex::new(ConnLog {
            host: host.into(),
            port,
            ..ConnLog::default()
        }));
        self.logs.push(log.clone());
        Ok(MockConnection {
            connect: script.connect,
            reads: script.reads,
            write_blocks: script.write_blocks,
            write_limit: script.write_limit,
            pending_read: VecDeque::new(),
            log,
        })
    }
}

pub struct MockConnection {
    connect: VecDeque<ConnectStep>,
    reads: VecDeque<ReadStep>,
    write_blocks: VecDeque<bool>,
    write_limit: usize,
    pending_read: VecDeque<u8>,
    log: Arc<Mutex<ConnLog>>,
}

impl Connection for MockConnection {
    fn poll_connect(&mut self, _now_ms: u64) -> Result<ConnectState, TransportError> {
        match self.connect.pop_front().unwrap_or(ConnectStep::Connected) {
            ConnectStep::Pending => Ok(ConnectState::Pending),
            ConnectStep::Connected => Ok(ConnectState::Connected),
            ConnectStep::Error(error) => Err(error),
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<ReadStatus, TransportError> {
        if !self.pending_read.is_empty() {
            let take = buf.len().min(self.pending_read.len());
            for slot in &mut buf[..take] {
                *slot = self.pending_read.pop_front().unwrap();
            }
            return Ok(ReadStatus::Data(take));
        }
        match self.reads.pop_front().unwrap_or(ReadStep::Eof) {
            ReadStep::WouldBlock => Ok(ReadStatus::WouldBlock),
            ReadStep::Eof => Ok(ReadStatus::Eof),
            ReadStep::Error(error) => Err(error),
            ReadStep::Data(data) => {
                let take = buf.len().min(data.len());
                buf[..take].copy_from_slice(&data[..take]);
                self.pending_read.extend(&data[take..]);
                Ok(ReadStatus::Data(take))
            }
        }
    }

    fn write(&mut self, buf: &[u8]) -> Result<WriteStatus, TransportError> {
        if self.write_blocks.pop_front().unwrap_or(false) {
            return Ok(WriteStatus::WouldBlock);
        }
        let take = buf.len().min(self.write_limit);
        if take == 0 {
            return Ok(WriteStatus::WouldBlock);
        }
        self.log.lock().unwrap().written.extend_from_slice(&buf[..take]);
        Ok(WriteStatus::Written(take))
    }

    fn close(&mut self) {
        self.log.lock().unwrap().closed = true;
    }

    fn abort(&mut self) {
        let mut log = self.log.lock().unwrap();
        log.closed = true;
        log.aborted = true;
    }
}

#[derive(Default)]
pub struct StoreLog {
    pub created: Vec<(String, Option<u64>)>,
    pub files: Vec<FileLog>,
}

#[derive(Default)]
pub struct FileLog {
    pub name: String,
    pub chunks: Vec<Vec<u8>>,
    pub finished: bool,
    pub aborted: bool,
    pub info: Option<DownloadInfo>,
}

#[derive(Clone, Default)]
pub struct FakeDownloads {
    pub log: Arc<Mutex<StoreLog>>,
}

pub struct FakeFile {
    log: Arc<Mutex<StoreLog>>,
    index: usize,
}

impl Downloads for FakeDownloads {
    type File = FakeFile;

    fn create(
        &mut self,
        suggested_name: &str,
        expected_len: Option<u64>,
    ) -> Result<Self::File, SinkError> {
        let mut log = self.log.lock().unwrap();
        let index = log.files.len();
        log.created.push((suggested_name.into(), expected_len));
        log.files.push(FileLog {
            name: suggested_name.into(),
            ..FileLog::default()
        });
        Ok(FakeFile {
            log: self.log.clone(),
            index,
        })
    }
}

impl DownloadFile for FakeFile {
    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        self.log.lock().unwrap().files[self.index]
            .chunks
            .push(chunk.to_vec());
        Ok(())
    }

    fn finish(self) -> Result<DownloadInfo, SinkError> {
        let mut log = self.log.lock().unwrap();
        let file = &mut log.files[self.index];
        file.finished = true;
        let bytes = file.chunks.iter().map(Vec::len).sum::<usize>() as u64;
        let info = DownloadInfo {
            name: file.name.clone(),
            path: Some(format!("Downloads/{}", file.name)),
            bytes,
        };
        file.info = Some(info.clone());
        Ok(info)
    }

    fn abort(self) {
        let mut log = self.log.lock().unwrap();
        log.files[self.index].aborted = true;
        log.files[self.index].chunks.clear();
    }
}
