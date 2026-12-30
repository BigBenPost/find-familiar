use chrono::Utc;
use familiar_core::config::PetPrefs;
use familiar_core::models::format_tokens;
use familiar_core::TelemetryHub;
use std::time::Instant;

fn main() {
    let prefs = PetPrefs {
        source_filter: "all".to_string(),
        ..Default::default()
    };
    let now_ms = Utc::now().timestamp_millis();

    let t0 = Instant::now();
    let mut hub = TelemetryHub::new(false);
    let snap = hub.refresh(&prefs, now_ms);
    let cold_refresh_ms = t0.elapsed().as_millis();

    let t_warm = Instant::now();
    let _snap2 = hub.refresh(&prefs, now_ms + 2_000);
    let warm_refresh_ms = t_warm.elapsed().as_millis();

    let t1 = Instant::now();
    let report = hub.daily_report(&prefs, 126, Some("all"), now_ms);
    let report_ms = t1.elapsed().as_millis();

    println!("=== Find Familiar Read-Only Local Check ===");
    println!("Cold refresh    : {} ms", cold_refresh_ms);
    println!("Warm 2s refresh : {} ms", warm_refresh_ms);
    println!("18w report time : {} ms", report_ms);
    println!("Sources found   : {:?}", snap.available_sources);
    for h in &snap.source_health {
        println!(
            "  - {:<26} status={:<8} records={}",
            h.id, h.status, h.record_count
        );
    }
    println!(
        "Quota provider  : {} ({:?}, plan='{}', buckets={})",
        snap.quota.provider_id,
        snap.quota.availability,
        snap.quota.plan_label,
        snap.quota.buckets.len()
    );
    for b in &snap.quota.buckets {
        println!(
            "  - {:<24} rem={:?}% reset={:?}",
            b.label, b.remaining_pct, b.reset_text
        );
    }
    println!(
        "Today ({}) : {} tokens ({} sessions)",
        snap.today.date,
        format_tokens(snap.today.total),
        snap.today.sessions
    );
    println!(
        "7d / 14d / 30d  : {} ({}d) / {} ({}d) / {} ({}d)",
        format_tokens(report.summary_7d.total),
        report.summary_7d.active_days,
        format_tokens(report.summary_14d.total),
        report.summary_14d.active_days,
        format_tokens(report.summary_30d.total),
        report.summary_30d.active_days
    );
    println!(
        "Active session  : present={} source={:?} model={:?}",
        snap.session.is_some(),
        snap.session.as_ref().map(|s| s.source.as_str()),
        snap.session.as_ref().map(|s| s.model.as_str())
    );
}
