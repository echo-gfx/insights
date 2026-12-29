use std::sync::Arc;

use gpui_kit::component::table::ColumnSort;
use insights_model::TrackDomain;
use insights_query::{
    MarkerStatistics, MarkerSummary,
    comparison::{Metric, Status},
    diff_summaries,
};

use super::table::{Filters, Markers, Rows};

fn fixtures() -> Rows {
    let record = |domain, name: &str, mean, p95, p99| MarkerSummary {
        domain,
        path: vec!["Render".into(), name.into()],
        inclusive_time_ns: mean,
        self_time_ns: mean,
        stats: MarkerStatistics {
            mean_ns: mean as f64,
            min_ns: 0,
            max_ns: p99,
            p50_ns: mean,
            p95_ns: p95,
            p99_ns: p99,
            call_count: 1,
        },
    };
    use TrackDomain::*;
    Rows::Diff(Arc::new(diff_summaries(
        &[
            record(Gpu, "Draw", 100, 120, 150),
            record(Cpu, "Draw", 100, 120, 150),
            record(Gpu, "Lighting", 100, 120, 150),
            record(Gpu, "Old", 100, 120, 150),
        ],
        &[
            record(Gpu, "Draw", 110, 140, 220),
            record(Cpu, "Draw", 120, 130, 160),
            record(Gpu, "Lighting", 10, 180, 200),
            record(Cpu, "New", 100, 120, 150),
        ],
    )))
}

#[test]
fn signed_delta_sort_uses_the_selected_statistic_and_keeps_missing_rows_last() {
    let rows = fixtures();
    let mut d = Markers::new(true);
    for (metric, domain, name) in [
        (Metric::Mean, TrackDomain::Cpu, "Draw"),
        (Metric::P95, TrackDomain::Gpu, "Lighting"),
        (Metric::P99, TrackDomain::Gpu, "Draw"),
    ] {
        d.replace(
            rows.clone(),
            Filters {
                metric,
                ..Default::default()
            },
        );
        let (top, path) = d.rows.key(d.order[0]);
        assert_eq!((top, path[1].as_str()), (domain, name));
        assert!(d.order[3..].iter().all(|&i| d.value(i, "delta").is_none()));
    }
    d.sort = vec![("delta".into(), ColumnSort::Ascending)];
    d.replace(rows, Filters::default());
    assert_eq!(d.value(d.order[0], "delta"), Some(-90.));
    assert!(d.order[3..].iter().all(|&i| d.value(i, "delta").is_none()));
}

#[test]
fn duplicate_names_remain_distinct_after_filtering_and_sorting() {
    let rows = fixtures();
    let mut d = Markers::new(true);
    d.replace(
        rows.clone(),
        Filters {
            query: "render / draw".into(),
            ..Default::default()
        },
    );
    assert_eq!(d.order.len(), 2);
    let gpu_key = d.rows.selection_key(d.order[1]);
    assert_ne!(gpu_key, d.rows.selection_key(d.order[0]));
    d.replace(
        rows,
        Filters {
            domain: Some(TrackDomain::Gpu),
            status: Some(Status::Regression),
            ..Default::default()
        },
    );
    assert_eq!(d.order.len(), 1);
    assert_eq!(d.rows.selection_key(d.order[0]), gpu_key);
    assert!(d.row_text(0).unwrap().starts_with("GPU  Render / Draw"));
}
