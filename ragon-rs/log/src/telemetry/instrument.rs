//! The registered metric instruments (specs/DREAMFERENCE_OBSERVABILITY.md §2.1). Name, kind, unit and
//! the allowed dimensions are fixed here before a value is shown or sent; a dimension is one of
//! `component`, `operation`, `outcome` and `error_kind`, so its values are bounded by their tables.

/// What a value says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The value at a time.
    Gauge,
    /// How many since the start.
    Counter,
    /// Measured durations.
    Histogram,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Gauge => "gauge",
            Kind::Counter => "counter",
            Kind::Histogram => "histogram",
        }
    }
}

/// One instrument. The unit is a UCUM code, as in OpenTelemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instrument {
    pub name: &'static str,
    pub kind: Kind,
    pub unit: &'static str,
    pub dimensions: &'static [&'static str],
}

const fn gauge(name: &'static str, unit: &'static str) -> Instrument {
    Instrument {
        name,
        kind: Kind::Gauge,
        unit,
        dimensions: &[],
    }
}

pub const ENGINE_SESSIONS: Instrument = gauge("ragon.engine.sessions", "{session}");
pub const ENGINE_OUTPUT_SPEED: Instrument = gauge("ragon.engine.output_speed", "{token}/s");
pub const ENGINE_QUEUE_DEPTH: Instrument = gauge("ragon.engine.queue_depth", "{request}");
/// The mean time to the first token of the requests of one sampling interval.
pub const ENGINE_FIRST_TOKEN: Instrument = gauge("ragon.engine.first_token", "s");
pub const NODE_MEMORY_USED: Instrument = gauge("ragon.node.memory_used", "By");
pub const NODE_MEMORY_FREE: Instrument = gauge("ragon.node.memory_free", "By");
/// The share of the last minute in which some task waited for memory.
pub const NODE_MEMORY_PRESSURE: Instrument = gauge("ragon.node.memory_pressure", "%");
pub const NODE_DISK_USED: Instrument = gauge("ragon.node.disk_used", "By");
pub const NODE_TEMPERATURE: Instrument = gauge("ragon.node.temperature", "Cel");
pub const NODE_POWER: Instrument = gauge("ragon.node.power", "W");
/// Admission and routing in the model gate: the spans `gate.route`.
pub const QUEUE_WAIT: Instrument = Instrument {
    name: "ragon.queue.wait",
    kind: Kind::Histogram,
    unit: "s",
    dimensions: &["component", "operation", "outcome"],
};
/// From the send to the first word, as the service that took the turn in saw it.
pub const CLIENT_FIRST_WORD: Instrument = Instrument {
    name: "ragon.client.first_word",
    kind: Kind::Histogram,
    unit: "s",
    dimensions: &["component", "operation"],
};
/// Spans that failed; a cancelled one did not.
pub const ERRORS: Instrument = Instrument {
    name: "ragon.operation.errors",
    kind: Kind::Counter,
    unit: "{error}",
    dimensions: &["component", "operation", "outcome", "error_kind"],
};

/// Every instrument there is.
pub const ALL: [Instrument; 13] = [
    ENGINE_SESSIONS,
    ENGINE_OUTPUT_SPEED,
    ENGINE_QUEUE_DEPTH,
    ENGINE_FIRST_TOKEN,
    NODE_MEMORY_USED,
    NODE_MEMORY_FREE,
    NODE_MEMORY_PRESSURE,
    NODE_DISK_USED,
    NODE_TEMPERATURE,
    NODE_POWER,
    QUEUE_WAIT,
    CLIENT_FIRST_WORD,
    ERRORS,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_dimensions_come_from_the_schema() {
        let mut names: Vec<_> = ALL.iter().map(|i| i.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ALL.len());
        for instrument in ALL {
            assert!(instrument.name.starts_with("ragon."), "{instrument:?}");
            assert!(!instrument.unit.is_empty(), "{instrument:?}");
            for dimension in instrument.dimensions {
                assert!(
                    ["component", "operation", "outcome", "error_kind"].contains(dimension),
                    "{instrument:?}"
                );
            }
        }
    }
}
