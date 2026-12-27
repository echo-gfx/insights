use insights_model::{FrameRecord, SourceFormat, StringInterner, TraceSession, Track, TrackKind};

/// Two-tier frame boundary detection:
/// 1. Explicit frame slices on the single highest-priority track (avoids duplicated frames across tracks).
/// 2. Fallback to Present / SwapBuffers intervals when explicit frame markers are absent.
pub(crate) fn detect_frames(s: &mut TraceSession) {
    let mut candidates = Vec::new();
    let (frames, source) = frame_ranges(&s.tracks, &s.strings, &mut candidates);
    s.frames = frames;
    if s.source_format == SourceFormat::Perfetto && candidates.len() > 1 {
        s.metadata.ambiguous_stream = true;
        s.warnings.push(format!(
            "Multiple GPU frame tracks with different boundaries ({}). Select columns.track_prefix for gating.",
            candidates.join(", ")
        ));
    }
    if let Some(source) = source {
        if source == "present_interval" {
            // Keep the leading fragment visible for navigation. Its initial
            // boundary is unknown, so never use it in pacing or CI statistics.
            s.metadata.warmup_frames = s.metadata.warmup_frames.max(1);
            s.warnings.push(
                "Present-derived intervals. Excluded the incomplete first interval from frame statistics."
                    .into(),
            );
        }
        s.metadata.frame_source.get_or_insert_with(|| source.into());
    }
}

fn frame_ranges(
    tracks: &[Track],
    strings: &StringInterner,
    candidates: &mut Vec<String>,
) -> (Vec<FrameRecord>, Option<&'static str>) {
    type ExplicitFrameCandidate = ((u8, usize), Vec<(u64, u64)>);
    let mut best_explicit: Option<ExplicitFrameCandidate> = None;

    for track in tracks {
        let Some(root_lane) = track.lanes.first() else {
            continue;
        };
        let mut ranges = Vec::new();
        for slice in &root_lane.slices {
            let name = strings.get(slice.name_id).unwrap_or("");
            let category = strings.get(slice.category_id).unwrap_or("");
            if is_explicit_frame_slice(name, category) {
                ranges.push((
                    slice.start_ns,
                    slice.start_ns.saturating_add(slice.dur_ns.max(1)),
                ));
            }
        }
        if ranges.is_empty() {
            continue;
        }
        let track_name = strings.get(track.name_id).unwrap_or("");
        let priority = if matches!(track.kind, TrackKind::GpuQueue { .. }) {
            3
        } else if contains_ascii_ci(track_name, b"render") {
            2
        } else {
            1
        };
        if priority == 3
            && ranges.len() >= 2
            && (candidates.is_empty()
                || best_explicit
                    .as_ref()
                    .is_some_and(|(_, previous)| previous != &ranges))
        {
            candidates.push(strings.get(track.name_id).unwrap_or("GPU").to_owned());
        }
        let score = (
            priority + if ranges.len() >= 2 { 4 } else { 0 },
            ranges.len(),
        );
        if best_explicit.as_ref().is_none_or(|(best, _)| score > *best) {
            best_explicit = Some((score, ranges));
        }
    }

    let mut ranges = best_explicit.map(|(_, ranges)| ranges).unwrap_or_default();
    let mut source = (!ranges.is_empty()).then_some("explicit_slice");
    if ranges.len() < 2 {
        let presents = present_intervals(tracks, strings);
        if presents.len() > ranges.len() {
            ranges = presents;
            source = Some("present_interval");
        }
    }
    let frames = ranges
        .into_iter()
        .enumerate()
        .map(|(idx, (start_ns, end_ns))| FrameRecord {
            frame_number: idx as u64,
            start_ns,
            end_ns,
        })
        .collect();
    (frames, source)
}

/// Choose one track after removing nested Present / SwapBuffers wrappers.
fn present_intervals(tracks: &[Track], strings: &StringInterner) -> Vec<(u64, u64)> {
    let mut best = Vec::new();
    for track in tracks {
        let mut presents = Vec::new();
        for lane in &track.lanes {
            for slice in &lane.slices {
                let name = strings.get(slice.name_id).unwrap_or("");
                if is_present_slice(name) {
                    presents.push((slice.start_ns, slice.end_ns()));
                }
            }
        }
        // Earlier starts and longer wrappers come first. Keep only increasing
        // end times, including a point at zero as the first boundary.
        presents.sort_unstable_by_key(|&(start, end)| (start, std::cmp::Reverse(end)));
        presents.dedup_by(|next, previous| next.1 <= previous.1);
        if presents.len() > best.len() {
            best = presents;
        }
    }
    let mut previous_end = 0;
    for (start, end) in &mut best {
        *start = previous_end;
        previous_end = *end;
    }
    best
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.len();
    if h.len() < n {
        return false;
    }
    let first = needle_lower[0];
    for i in 0..=h.len() - n {
        if h[i].to_ascii_lowercase() == first
            && h[i + 1..i + n]
                .iter()
                .zip(&needle_lower[1..])
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            return true;
        }
    }
    false
}

#[inline]
fn is_explicit_frame_slice(name: &str, category: &str) -> bool {
    if contains_ascii_ci(category, b"frametimeline") {
        return true;
    }
    let b = name.as_bytes();
    if b.len() >= 5 && b[..5].eq_ignore_ascii_case(b"frame") {
        if b.len() == 5 || b[5] == b' ' || b[5] == b'#' {
            return true;
        }
        if b.eq_ignore_ascii_case(b"frametick") {
            return true;
        }
    }
    name.eq_ignore_ascii_case("renderframe")
        || name.eq_ignore_ascii_case("choreographer#doframe")
        || name.eq_ignore_ascii_case("actual timeline")
        || name.eq_ignore_ascii_case("expected timeline")
}

#[inline]
fn is_present_slice(name: &str) -> bool {
    name.eq_ignore_ascii_case("present")
        || contains_ascii_ci(name, b"queuepresent")
        || contains_ascii_ci(name, b"idxgiswapchain::present")
        || contains_ascii_ci(name, b"swapbuffers")
        || contains_ascii_ci(name, b"cametaldrawable")
}
