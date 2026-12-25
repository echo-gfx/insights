use rustc_hash::FxHashMap;

use crate::perfetto_proto::{BuiltinClock, ClockSnapshot};

#[derive(Clone, Copy, Debug)]
pub(super) struct ClockConverter {
    pub(super) multiplier_ns: u64,
    pub(super) offset_ns: i128,
    pub(super) incremental: bool,
}

impl Default for ClockConverter {
    fn default() -> Self {
        Self {
            multiplier_ns: 1,
            offset_ns: 0,
            incremental: false,
        }
    }
}

/// Deferred raw timestamp captured while streaming so late `ClockSnapshot` packets apply globally.
#[derive(Clone, Copy, Debug)]
pub(super) struct RawClockStamp {
    pub(super) raw_timestamp: u64,
    pub(super) clock_id: Option<u32>,
    pub(super) default_clock_id: Option<u32>,
    pub(super) sequence_id: u32,
    pub(super) reset_epoch: u32,
    pub(super) order: u64,
}

/// Global clock synchronization table shared across all packet sequences.
#[derive(Default)]
pub(super) struct GlobalClockState {
    primary_clock_id: u32,
    converters: FxHashMap<u32, ClockConverter>,
    has_incremental: bool,
}

impl GlobalClockState {
    pub(super) fn update_from_snapshot(&mut self, snapshot: &ClockSnapshot) {
        let primary_clock_id = snapshot
            .primary_trace_clock
            .unwrap_or(BuiltinClock::Boottime as i32) as u32;
        let primary_time = snapshot
            .clocks
            .iter()
            .find(|clock| clock.clock_id == Some(primary_clock_id))
            .and_then(|clock| clock.timestamp)
            .unwrap_or_default();
        self.primary_clock_id = primary_clock_id;
        for clock in &snapshot.clocks {
            let Some(clock_id) = clock.clock_id else {
                continue;
            };
            let multiplier_ns = if clock_id == primary_clock_id {
                1
            } else {
                clock.unit_multiplier_ns.unwrap_or(1).max(1)
            };
            let source_time_ns = clock
                .timestamp
                .unwrap_or_default()
                .saturating_mul(multiplier_ns);
            let offset_ns = primary_time as i128 - source_time_ns as i128;
            let incremental = clock.is_incremental.unwrap_or(false);
            self.converters.insert(
                clock_id,
                ClockConverter {
                    multiplier_ns,
                    offset_ns,
                    incremental,
                },
            );
        }
        self.has_incremental = self.converters.values().any(|c| c.incremental);
    }

    #[inline]
    pub(super) fn has_incremental(&self) -> bool {
        self.has_incremental
    }

    #[inline]
    fn effective_clock_id(&self, packet_clock: Option<u32>, default_clock: Option<u32>) -> u32 {
        packet_clock.or(default_clock).unwrap_or({
            if self.primary_clock_id == 0 {
                BuiltinClock::Boottime as u32
            } else {
                self.primary_clock_id
            }
        })
    }

    /// Order-independent conversion fast path used when no clock is incremental.
    #[inline]
    pub(super) fn convert_absolute(&self, stamp: RawClockStamp) -> u64 {
        if self.converters.is_empty() {
            return stamp.raw_timestamp;
        }
        let clock_id = self.effective_clock_id(stamp.clock_id, stamp.default_clock_id);
        let converter = self.converters.get(&clock_id).copied().unwrap_or_default();
        let converted =
            stamp.raw_timestamp as i128 * converter.multiplier_ns as i128 + converter.offset_ns;
        converted.clamp(0, u64::MAX as i128) as u64
    }

    #[inline]
    pub(super) fn convert(
        &self,
        stamp: RawClockStamp,
        incremental_state: &mut FxHashMap<(u32, u32, u32), u64>,
    ) -> u64 {
        let clock_id = self.effective_clock_id(stamp.clock_id, stamp.default_clock_id);
        let converter = self.converters.get(&clock_id).copied().unwrap_or_default();
        let timestamp = if converter.incremental {
            let value = incremental_state
                .entry((stamp.sequence_id, stamp.reset_epoch, clock_id))
                .or_default();
            *value = value.saturating_add(stamp.raw_timestamp);
            *value
        } else {
            stamp.raw_timestamp
        };
        let converted = timestamp as i128 * converter.multiplier_ns as i128 + converter.offset_ns;
        converted.clamp(0, u64::MAX as i128) as u64
    }
}
