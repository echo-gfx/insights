use rustc_hash::FxHashMap;

use crate::perfetto_proto::{BuiltinClock, ClockSnapshot};

const SEQUENCE_SCOPED_CLOCK_START: u32 = 64;
const SEQUENCE_SCOPED_CLOCK_END: u32 = 128;

#[derive(Clone, Copy, Debug)]
pub(super) struct ClockConverter {
    pub(super) multiplier_ns: u64,
    pub(super) offset_ns: i128,
    pub(super) base_timestamp: u64,
    pub(super) incremental: bool,
    /// Snapshot epoch that defined this converter, used to reset incremental accumulators on re-sync.
    pub(super) converter_epoch: u32,
}

impl Default for ClockConverter {
    fn default() -> Self {
        Self {
            multiplier_ns: 1,
            offset_ns: 0,
            base_timestamp: 0,
            incremental: false,
            converter_epoch: 0,
        }
    }
}

/// Deferred raw packet timestamp captured once per timestamped `TracePacket`.
#[derive(Clone, Copy, Debug)]
pub(super) struct RawClockStamp {
    pub(super) raw_timestamp: u64,
    pub(super) clock_id: Option<u32>,
    pub(super) default_clock_id: Option<u32>,
    pub(super) sequence_id: u32,
    pub(super) reset_epoch: u32,
    pub(super) snapshot_epoch: u32,
}

#[derive(Clone, Default)]
struct ClockEpoch {
    primary_clock_id: u32,
    /// Keyed by `(Some(sequence_id), clock_id)` for sequence-scoped clocks (`64..128`)
    /// and `(None, clock_id)` for global clocks or fallback lookups.
    converters: FxHashMap<(Option<u32>, u32), ClockConverter>,
}

/// Epoch-versioned clock synchronization table shared across all packet sequences.
#[derive(Default)]
pub(super) struct GlobalClockState {
    epochs: Vec<ClockEpoch>,
    has_incremental: bool,
}

impl GlobalClockState {
    #[inline]
    pub(super) fn snapshot_epoch(&self) -> u32 {
        self.epochs.len() as u32
    }

    pub(super) fn update_from_snapshot(&mut self, sequence_id: u32, snapshot: &ClockSnapshot) {
        let primary_clock_id = snapshot
            .primary_trace_clock
            .filter(|&id| id > 0)
            .map_or(BuiltinClock::Boottime as u32, |id| id as u32);
        let Some(primary_time) = snapshot
            .clocks
            .iter()
            .find(|clock| clock.clock_id == Some(primary_clock_id))
            .and_then(|clock| clock.timestamp)
        else {
            return;
        };

        let mut epoch = self.epochs.last().cloned().unwrap_or_default();
        let new_epoch_id = (self.epochs.len() + 1) as u32;
        epoch.primary_clock_id = primary_clock_id;

        for clock in &snapshot.clocks {
            let Some(clock_id) = clock.clock_id else {
                continue;
            };
            let multiplier_ns = if clock_id == primary_clock_id {
                1
            } else {
                clock.unit_multiplier_ns.unwrap_or(1).max(1)
            };
            let base_timestamp = clock.timestamp.unwrap_or_default();
            let source_time_ns = i128::from(base_timestamp) * i128::from(multiplier_ns);
            let offset_ns = i128::from(primary_time) - source_time_ns;
            let incremental = clock.is_incremental.unwrap_or(false);
            let converter = ClockConverter {
                multiplier_ns,
                offset_ns,
                base_timestamp,
                incremental,
                converter_epoch: new_epoch_id,
            };
            if is_sequence_scoped(clock_id) {
                epoch
                    .converters
                    .insert((Some(sequence_id), clock_id), converter);
                // Also retain an unscoped fallback for traces whose producer sequence
                // emits a global ClockSnapshot on a separate service sequence.
                epoch.converters.insert((None, clock_id), converter);
            } else {
                epoch.converters.insert((None, clock_id), converter);
            }
        }

        self.has_incremental |= epoch.converters.values().any(|c| c.incremental);
        self.epochs.push(epoch);
    }

    /// Resolves all per-packet timestamps once in packet order.
    pub(super) fn resolve_all(&self, stamps: &[RawClockStamp]) -> Vec<u64> {
        if self.epochs.is_empty() {
            return stamps.iter().map(|s| s.raw_timestamp).collect();
        }
        if !self.has_incremental {
            return stamps.iter().map(|&s| self.convert_absolute(s)).collect();
        }
        let mut incremental_state: FxHashMap<(u32, u32, u32, u32), u64> = FxHashMap::default();
        stamps
            .iter()
            .map(|&stamp| self.convert_with_state(stamp, &mut incremental_state))
            .collect()
    }

    #[inline]
    fn epoch_for(&self, snapshot_epoch: u32) -> Option<&ClockEpoch> {
        if self.epochs.is_empty() {
            return None;
        }
        if snapshot_epoch == 0 {
            self.epochs.first()
        } else {
            self.epochs
                .get((snapshot_epoch - 1) as usize)
                .or_else(|| self.epochs.last())
        }
    }

    #[inline]
    fn lookup(&self, stamp: RawClockStamp) -> Option<(u32, ClockConverter)> {
        let epoch = self.epoch_for(stamp.snapshot_epoch)?;
        let clock_id =
            stamp
                .clock_id
                .or(stamp.default_clock_id)
                .unwrap_or(if epoch.primary_clock_id == 0 {
                    BuiltinClock::Boottime as u32
                } else {
                    epoch.primary_clock_id
                });
        let converter = if is_sequence_scoped(clock_id) {
            epoch
                .converters
                .get(&(Some(stamp.sequence_id), clock_id))
                .or_else(|| epoch.converters.get(&(None, clock_id)))
                .copied()
                .unwrap_or_default()
        } else {
            epoch
                .converters
                .get(&(None, clock_id))
                .copied()
                .unwrap_or_default()
        };
        Some((clock_id, converter))
    }

    #[inline]
    fn convert_absolute(&self, stamp: RawClockStamp) -> u64 {
        let Some((_, converter)) = self.lookup(stamp) else {
            return stamp.raw_timestamp;
        };
        let converted = i128::from(stamp.raw_timestamp) * i128::from(converter.multiplier_ns)
            + converter.offset_ns;
        converted.clamp(0, i128::from(u64::MAX)) as u64
    }

    #[inline]
    fn convert_with_state(
        &self,
        stamp: RawClockStamp,
        incremental_state: &mut FxHashMap<(u32, u32, u32, u32), u64>,
    ) -> u64 {
        let Some((clock_id, converter)) = self.lookup(stamp) else {
            return stamp.raw_timestamp;
        };
        let timestamp = if converter.incremental {
            let value = incremental_state
                .entry((
                    stamp.sequence_id,
                    stamp.reset_epoch,
                    converter.converter_epoch,
                    clock_id,
                ))
                .or_insert(converter.base_timestamp);
            *value = value.saturating_add(stamp.raw_timestamp);
            *value
        } else {
            stamp.raw_timestamp
        };
        let converted =
            i128::from(timestamp) * i128::from(converter.multiplier_ns) + converter.offset_ns;
        converted.clamp(0, i128::from(u64::MAX)) as u64
    }
}

#[inline]
fn is_sequence_scoped(clock_id: u32) -> bool {
    (SEQUENCE_SCOPED_CLOCK_START..SEQUENCE_SCOPED_CLOCK_END).contains(&clock_id)
}
