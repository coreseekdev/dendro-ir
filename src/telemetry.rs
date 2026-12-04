//! Telemetry contract (H20): metrics, spans and wait events alongside the
//! per-operator profile.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetricSample {
    pub name: String,
    pub kind: MetricKind,
    pub value: f64,
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    samples: Vec<MetricSample>,
}

impl Metrics {
    pub fn record(
        &mut self,
        name: impl Into<String>,
        kind: MetricKind,
        value: f64,
        labels: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) {
        self.samples.push(MetricSample {
            name: name.into(),
            kind,
            value,
            labels: labels
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        });
    }

    pub fn counter_sum(&self, name: &str) -> f64 {
        self.samples
            .iter()
            .filter(|sample| sample.name == name && sample.kind == MetricKind::Counter)
            .map(|sample| sample.value)
            .sum()
    }

    pub fn latest(&self, name: &str) -> Option<f64> {
        self.samples
            .iter()
            .rev()
            .find(|sample| sample.name == name)
            .map(|sample| sample.value)
    }

    pub fn samples(&self) -> &[MetricSample] {
        &self.samples
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub trace_id: String,
    pub span_id: u64,
    pub parent: Option<u64>,
    pub name: String,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    pub spans: Vec<Span>,
}

impl Trace {
    pub fn push(&mut self, span: Span) {
        self.spans.push(span);
    }

    pub fn roots(&self) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(|span| span.parent.is_none())
    }

    pub fn children(&self, parent: u64) -> impl Iterator<Item = &Span> {
        self.spans
            .iter()
            .filter(move |span| span.parent == Some(parent))
    }

    pub fn total_elapsed_us(&self) -> u64 {
        self.spans.iter().map(|span| span.elapsed_us).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitEvent {
    pub kind: String,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitProfile {
    pub events: Vec<WaitEvent>,
}

impl WaitProfile {
    pub fn record(&mut self, kind: impl Into<String>, elapsed_us: u64) {
        self.events.push(WaitEvent {
            kind: kind.into(),
            elapsed_us,
        });
    }

    pub fn elapsed(&self, kind: &str) -> u64 {
        self.events
            .iter()
            .filter(|event| event.kind == kind)
            .map(|event| event.elapsed_us)
            .sum()
    }
}
