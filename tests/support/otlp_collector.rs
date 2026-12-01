//! An in-process fake OTLP/HTTP trace collector for the telemetry tests (#1442). It records
//! each export's path, headers and protobuf body; as a black hole it accepts connections and
//! never reads or answers them.
#![allow(dead_code)]
use opentelemetry_proto::tonic::{
    collector::trace::v1::ExportTraceServiceRequest,
    common::v1::{KeyValue, any_value},
};
use prost::Message;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// One received export.
#[derive(Clone, Debug)]
pub struct Export {
    pub path: String,
    /// Lowercased names.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Attr {
    Str(String),
    Int(i64),
    Bool(bool),
    Other,
}

impl Attr {
    pub fn str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value),
            _ => None,
        }
    }
}

/// One exported span, flattened with its resource.
#[derive(Clone, Debug)]
pub struct SpanRecord {
    pub name: String,
    pub kind: i32,
    pub attributes: BTreeMap<String, Attr>,
    pub resource: BTreeMap<String, Attr>,
    pub status_code: i32,
    pub status_message: String,
    pub start: u64,
    pub end: u64,
}

impl SpanRecord {
    pub fn attr(&self, key: &str) -> Option<&Attr> {
        self.attributes.get(key)
    }

    pub fn label(&self, key: &str) -> Option<&str> {
        self.attr(key).and_then(Attr::str)
    }

    pub fn process(&self) -> Option<&str> {
        self.resource.get("trellis.process").and_then(Attr::str)
    }
}

/// The collector owns its accept thread and every connection it accepted: [`Collector::shutdown`]
/// (or drop) stops accepting, closes the connections and joins every thread.
pub struct Collector {
    /// The base URL, for `OTEL_EXPORTER_OTLP_ENDPOINT`.
    pub endpoint: String,
    exports: Arc<Mutex<Vec<Export>>>,
    /// Every accepted connection; a black hole only holds them.
    connections: Arc<Mutex<Vec<TcpStream>>>,
    stop: Arc<AtomicBool>,
    acceptor: Option<JoinHandle<Vec<JoinHandle<()>>>>,
}

impl Collector {
    /// A collector that answers every export with an empty success.
    pub fn start() -> Self {
        Self::listen(false)
    }

    /// A collector that accepts connections and never answers: an export waits out its
    /// own timeout.
    pub fn black_hole() -> Self {
        Self::listen(true)
    }

    fn listen(silent: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        // Polled, never a blocking accept: the stop flag ends the thread (#742).
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let exports = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (recorded, held, stopping) = (exports.clone(), connections.clone(), stop.clone());
        let acceptor = thread::spawn(move || {
            let mut handlers = Vec::new();
            while !stopping.load(Ordering::Acquire) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // An accepted socket may inherit the listener's non-blocking mode.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
                    .unwrap();
                held.lock().unwrap().push(stream.try_clone().unwrap());
                if !silent {
                    let recorded = recorded.clone();
                    handlers.push(thread::spawn(move || serve(stream, &recorded)));
                }
            }
            handlers
        });
        Self {
            endpoint,
            exports,
            connections,
            stop,
            acceptor: Some(acceptor),
        }
    }

    /// Stop accepting, close every accepted connection and join every thread.
    pub fn shutdown(&mut self) {
        let Some(acceptor) = self.acceptor.take() else {
            return;
        };
        self.stop.store(true, Ordering::Release);
        let handlers = acceptor.join().expect("the collector's accept thread");
        for stream in self.connections.lock().unwrap().iter() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        for handler in handlers {
            handler.join().expect("a collector connection thread");
        }
    }

    pub fn exports(&self) -> Vec<Export> {
        self.exports.lock().unwrap().clone()
    }

    /// How many connections the collector has accepted.
    pub fn connections(&self) -> usize {
        self.connections.lock().unwrap().len()
    }

    pub fn spans(&self) -> Vec<SpanRecord> {
        self.exports()
            .iter()
            .flat_map(|export| decode(&export.body))
            .collect()
    }

    /// Wait until `ready` holds over every span received so far, and return them.
    pub fn wait_for(&self, what: &str, ready: impl Fn(&[SpanRecord]) -> bool) -> Vec<SpanRecord> {
        let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let spans = self.spans();
            if ready(&spans) {
                return spans;
            }
            if std::time::Instant::now() >= deadline {
                let seen: Vec<String> = spans
                    .iter()
                    .map(|span| format!("{} ({:?})", span.name, span.process()))
                    .collect();
                panic!("{what} did not arrive (hang); received {seen:?}");
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Answer HTTP/1.1 exports on one connection until the client or shutdown closes it.
fn serve(stream: TcpStream, exports: &Mutex<Vec<Export>>) {
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    loop {
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let length = headers
            .get("content-length")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        exports.lock().unwrap().push(Export {
            path,
            headers,
            body,
        });
        let answered = writer.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/x-protobuf\r\ncontent-length: 0\r\n\r\n",
        );
        if answered.is_err() {
            return;
        }
    }
}

fn attributes(values: &[KeyValue]) -> BTreeMap<String, Attr> {
    values
        .iter()
        .map(|kv| {
            let value = match kv.value.as_ref().and_then(|value| value.value.as_ref()) {
                Some(any_value::Value::StringValue(value)) => Attr::Str(value.clone()),
                Some(any_value::Value::IntValue(value)) => Attr::Int(*value),
                Some(any_value::Value::BoolValue(value)) => Attr::Bool(*value),
                _ => Attr::Other,
            };
            (kv.key.clone(), value)
        })
        .collect()
}

/// Every span of one protobuf `ExportTraceServiceRequest`.
pub fn decode(body: &[u8]) -> Vec<SpanRecord> {
    let request = ExportTraceServiceRequest::decode(body).expect("an OTLP protobuf trace export");
    let mut spans = Vec::new();
    for resource_spans in request.resource_spans {
        let resource = attributes(
            &resource_spans
                .resource
                .map(|resource| resource.attributes)
                .unwrap_or_default(),
        );
        for scope in resource_spans.scope_spans {
            for span in scope.spans {
                let status = span.status.unwrap_or_default();
                spans.push(SpanRecord {
                    name: span.name,
                    kind: span.kind,
                    attributes: attributes(&span.attributes),
                    resource: resource.clone(),
                    status_code: status.code,
                    status_message: status.message,
                    start: span.start_time_unix_nano,
                    end: span.end_time_unix_nano,
                });
            }
        }
    }
    spans
}
