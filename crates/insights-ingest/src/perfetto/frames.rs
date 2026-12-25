use insights_model::{FrameRecord, SourceFormat, StringInterner, TraceSession, Track, TrackKind};

/// Two-tier frame boundary detection:
/// 1. Explicit frame slices on the single highest-priority track (avoids duplicated frames across tracks).
/// 2. Fallback to Present / SwapBuffers intervals when explicit frame markers are absent.
pub(crate) fn detect_frames(s: &mut TraceSession) {
    let mut candidates = Vec::new();
    let (frames, source) = frame_ranges(&s.tracks, &s.strings, s.end_ns, &mut candidates);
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
    session_end_ns: u64,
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
                ranges.push((slice.start_ns, slice.end_ns()));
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

    if best_explicit.as_ref().is_some_and(|(_, r)| r.len() >= 2)
        && let Some((_, mut ranges)) = best_explicit
    {
        ranges.sort_unstable_by_key(|(start_ns, _)| *start_ns);
        return (
            ranges
                .into_iter()
                .enumerate()
                .map(|(idx, (start_ns, end_ns))| FrameRecord {
                    frame_number: idx as u64,
                    start_ns,
                    end_ns: end_ns.max(start_ns.saturating_add(1)),
                })
                .collect(),
            Some("explicit_slice"),
        );
    }

    // Tier 2: Present / SwapBuffers events across all tracks & depths.
    let mut best_presents: Option<(usize, Vec<(u64, u64)>)> = None;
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
        if presents.is_empty() {
            continue;
        }
        let count = presents.len();
        if best_presents.as_ref().is_none_or(|(best, _)| count > *best) {
            best_presents = Some((count, presents));
        }
    }

    if let Some((_, mut presents)) =
        best_presents.filter(|(count, _)| *count >= 2 || best_explicit.is_none())
    {
        presents.sort_unstable_by_key(|(_, end_ns)| *end_ns);
        let mut frames = Vec::with_capacity(presents.len());
        let mut prev_end = 0_u64;
        for (idx, (start_ns, end_ns)) in presents.into_iter().enumerate() {
            let frame_start = if idx == 0 {
                prev_end.min(start_ns)
            } else {
                prev_end
            };
            let frame_end = end_ns
                .max(frame_start.saturating_add(1))
                .min(session_end_ns.max(frame_start.saturating_add(1)));
            frames.push(FrameRecord {
                frame_number: idx as u64,
                start_ns: frame_start,
                end_ns: frame_end,
            });
            prev_end = frame_end;
        }
        return (frames, Some("present_interval"));
    }

    if let Some((_, mut ranges)) = best_explicit {
        ranges.sort_unstable_by_key(|(start_ns, _)| *start_ns);
        return (
            ranges
                .into_iter()
                .enumerate()
                .map(|(idx, (start_ns, end_ns))| FrameRecord {
                    frame_number: idx as u64,
                    start_ns,
                    end_ns: end_ns.max(start_ns.saturating_add(1)),
                })
                .collect(),
            Some("explicit_slice"),
        );
    }

    (Vec::new(), None)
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
