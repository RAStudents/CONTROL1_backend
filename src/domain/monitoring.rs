use crate::domain::error::{Error, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CpuInput {
    usage_percent: Option<f64>,
    temperature_c: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GpuInput {
    usage_percent: Option<f64>,
    temperature_c: Option<f64>,
    memory_usage_percent: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryInput {
    usage_percent: Option<f64>,
    used_mb: Option<i64>,
    total_mb: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StorageInput {
    usage_percent: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NetworkInput {
    rssi_dbm: Option<f64>,
    latency_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotInput {
    captured_at: DateTime<Utc>,
    cpu: Option<CpuInput>,
    gpu: Option<GpuInput>,
    memory: Option<MemoryInput>,
    storage: Option<StorageInput>,
    network: Option<NetworkInput>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerformanceInput {
    fps_input: Option<f64>,
    fps_processed: Option<f64>,
    inference_latency_ms: Option<f64>,
    capture_latency_ms: Option<f64>,
    preprocess_latency_ms: Option<f64>,
    postprocess_latency_ms: Option<f64>,
    total_latency_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CpuMetrics {
    pub(crate) usage_percent: Option<f64>,
    pub(crate) temperature_c: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct GpuMetrics {
    pub(crate) usage_percent: Option<f64>,
    pub(crate) temperature_c: Option<f64>,
    pub(crate) memory_usage_percent: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct MemoryMetrics {
    pub(crate) usage_percent: Option<f64>,
    pub(crate) used_mb: Option<i64>,
    pub(crate) total_mb: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct StorageMetrics {
    pub(crate) usage_percent: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct NetworkMetrics {
    pub(crate) rssi_dbm: Option<f64>,
    pub(crate) latency_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Health {
    pub(crate) cpu: Option<CpuMetrics>,
    pub(crate) gpu: Option<GpuMetrics>,
    pub(crate) memory: Option<MemoryMetrics>,
    pub(crate) storage: Option<StorageMetrics>,
    pub(crate) network: Option<NetworkMetrics>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct DeviceSnapshot {
    pub(crate) captured_at: DateTime<Utc>,
    pub(crate) cpu: Option<CpuMetrics>,
    pub(crate) gpu: Option<GpuMetrics>,
    pub(crate) memory: Option<MemoryMetrics>,
    pub(crate) storage: Option<StorageMetrics>,
    pub(crate) network: Option<NetworkMetrics>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Performance {
    pub(crate) fps_input: Option<f64>,
    pub(crate) fps_processed: Option<f64>,
    pub(crate) inference_latency_ms: Option<f64>,
    pub(crate) capture_latency_ms: Option<f64>,
    pub(crate) preprocess_latency_ms: Option<f64>,
    pub(crate) postprocess_latency_ms: Option<f64>,
    pub(crate) total_latency_ms: Option<f64>,
}

pub(crate) fn validation_error(fields: impl IntoIterator<Item = String>) -> Error {
    let mut fields: Vec<String> = fields.into_iter().collect();
    fields.sort();
    fields.dedup();
    Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": fields}))
}

fn check_finite(value: Option<f64>, field: &str, invalid: &mut Vec<String>) -> Option<f64> {
    match value {
        Some(number) if !number.is_finite() => {
            invalid.push(field.to_owned());
            None
        }
        number => number,
    }
}

fn check_range(
    value: Option<f64>,
    min: f64,
    max: f64,
    field: &str,
    invalid: &mut Vec<String>,
) -> Option<f64> {
    match check_finite(value, field, invalid) {
        Some(number) if !(min..=max).contains(&number) => {
            invalid.push(field.to_owned());
            None
        }
        number => number,
    }
}

fn check_min(value: Option<f64>, min: f64, field: &str, invalid: &mut Vec<String>) -> Option<f64> {
    match check_finite(value, field, invalid) {
        Some(number) if number < min => {
            invalid.push(field.to_owned());
            None
        }
        number => number,
    }
}

fn check_integer(
    value: Option<i64>,
    min: i64,
    field: &str,
    invalid: &mut Vec<String>,
) -> Option<i64> {
    match value {
        Some(number) if number < min => {
            invalid.push(field.to_owned());
            None
        }
        number => number,
    }
}

fn convert_cpu(
    input: Option<CpuInput>,
    prefix: &str,
    invalid: &mut Vec<String>,
) -> Option<CpuMetrics> {
    input.map(|value| CpuMetrics {
        usage_percent: check_range(
            value.usage_percent,
            0.0,
            100.0,
            &format!("{prefix}.cpu.usage_percent"),
            invalid,
        ),
        temperature_c: check_finite(
            value.temperature_c,
            &format!("{prefix}.cpu.temperature_c"),
            invalid,
        ),
    })
}

fn convert_gpu(
    input: Option<GpuInput>,
    prefix: &str,
    invalid: &mut Vec<String>,
) -> Option<GpuMetrics> {
    input.map(|value| GpuMetrics {
        usage_percent: check_range(
            value.usage_percent,
            0.0,
            100.0,
            &format!("{prefix}.gpu.usage_percent"),
            invalid,
        ),
        temperature_c: check_finite(
            value.temperature_c,
            &format!("{prefix}.gpu.temperature_c"),
            invalid,
        ),
        memory_usage_percent: check_range(
            value.memory_usage_percent,
            0.0,
            100.0,
            &format!("{prefix}.gpu.memory_usage_percent"),
            invalid,
        ),
    })
}

fn convert_memory(
    input: Option<MemoryInput>,
    prefix: &str,
    invalid: &mut Vec<String>,
) -> Option<MemoryMetrics> {
    input.map(|value| MemoryMetrics {
        usage_percent: check_range(
            value.usage_percent,
            0.0,
            100.0,
            &format!("{prefix}.memory.usage_percent"),
            invalid,
        ),
        used_mb: check_integer(
            value.used_mb,
            0,
            &format!("{prefix}.memory.used_mb"),
            invalid,
        ),
        total_mb: check_integer(
            value.total_mb,
            1,
            &format!("{prefix}.memory.total_mb"),
            invalid,
        ),
    })
}

fn convert_storage(
    input: Option<StorageInput>,
    prefix: &str,
    invalid: &mut Vec<String>,
) -> Option<StorageMetrics> {
    input.map(|value| StorageMetrics {
        usage_percent: check_range(
            value.usage_percent,
            0.0,
            100.0,
            &format!("{prefix}.storage.usage_percent"),
            invalid,
        ),
    })
}

fn convert_network(
    input: Option<NetworkInput>,
    prefix: &str,
    invalid: &mut Vec<String>,
) -> Option<NetworkMetrics> {
    input.map(|value| NetworkMetrics {
        rssi_dbm: check_finite(
            value.rssi_dbm,
            &format!("{prefix}.network.rssi_dbm"),
            invalid,
        ),
        latency_ms: check_min(
            value.latency_ms,
            0.0,
            &format!("{prefix}.network.latency_ms"),
            invalid,
        ),
    })
}

pub(crate) fn parse_snapshot(input: SnapshotInput) -> Result<DeviceSnapshot> {
    let mut invalid = Vec::new();
    let snapshot = DeviceSnapshot {
        captured_at: input.captured_at,
        cpu: convert_cpu(input.cpu, "device_snapshot", &mut invalid),
        gpu: convert_gpu(input.gpu, "device_snapshot", &mut invalid),
        memory: convert_memory(input.memory, "device_snapshot", &mut invalid),
        storage: convert_storage(input.storage, "device_snapshot", &mut invalid),
        network: convert_network(input.network, "device_snapshot", &mut invalid),
    };
    if invalid.is_empty() {
        Ok(snapshot)
    } else {
        Err(validation_error(invalid))
    }
}

fn parse_performance(input: &PerformanceInput, invalid: &mut Vec<String>) -> Performance {
    Performance {
        fps_input: check_min(input.fps_input, 0.0, "performance.fps_input", invalid),
        fps_processed: check_min(
            input.fps_processed,
            0.0,
            "performance.fps_processed",
            invalid,
        ),
        inference_latency_ms: check_min(
            input.inference_latency_ms,
            0.0,
            "performance.inference_latency_ms",
            invalid,
        ),
        capture_latency_ms: check_min(
            input.capture_latency_ms,
            0.0,
            "performance.capture_latency_ms",
            invalid,
        ),
        preprocess_latency_ms: check_min(
            input.preprocess_latency_ms,
            0.0,
            "performance.preprocess_latency_ms",
            invalid,
        ),
        postprocess_latency_ms: check_min(
            input.postprocess_latency_ms,
            0.0,
            "performance.postprocess_latency_ms",
            invalid,
        ),
        total_latency_ms: check_min(
            input.total_latency_ms,
            0.0,
            "performance.total_latency_ms",
            invalid,
        ),
    }
}

pub(crate) fn parse_performance_option(
    input: Option<PerformanceInput>,
) -> Result<Option<Performance>> {
    let Some(input) = input else {
        return Ok(None);
    };
    let mut invalid = Vec::new();
    let performance = parse_performance(&input, &mut invalid);
    if invalid.is_empty() {
        Ok(Some(performance))
    } else {
        Err(validation_error(invalid))
    }
}

#[cfg(test)]
mod tests {
    use super::{DeviceSnapshot, Health, parse_performance_option, parse_snapshot};
    use serde_json::{Value, json};

    #[test]
    fn telemetry_projection_preserves_zero_and_unavailable_values() {
        let health: Health = serde_json::from_value(json!({
            "storage": {"usage_percent": 0},
            "cpu": {"usage_percent": null, "temperature_c": 61.5},
            "network": {"rssi_dbm": null, "latency_ms": 0}
        }))
        .expect("stored health");
        let value = serde_json::to_value(health).expect("health json");
        assert_eq!(value["storage"]["usage_percent"], json!(0.0));
        assert_eq!(value["cpu"]["usage_percent"], Value::Null);
        assert_eq!(value["network"]["rssi_dbm"], Value::Null);
        assert_eq!(value["network"]["latency_ms"], json!(0.0));
    }

    #[test]
    fn event_snapshot_and_performance_are_schema_whitelisted() {
        let snapshot = parse_snapshot(
            serde_json::from_value(json!({
                "captured_at": "2026-09-16T18:07:11Z",
                "storage": {"usage_percent": 79.1},
                "cpu": {"usage_percent": 68}
            }))
            .expect("snapshot input"),
        )
        .expect("valid snapshot");
        assert_eq!(snapshot.storage.expect("storage").usage_percent, Some(79.1));
        assert!(snapshot.gpu.is_none());

        let error = parse_snapshot(
            serde_json::from_value(json!({
                "captured_at": "2026-09-16T18:07:11Z",
                "cpu": {"usage_percent": 180}
            }))
            .expect("snapshot input"),
        )
        .expect_err("out of range snapshot");
        assert_eq!(
            error.details["invalid_fields"],
            json!(["device_snapshot.cpu.usage_percent"])
        );

        let error = parse_performance_option(Some(
            serde_json::from_value(json!({"fps_input": -1})).expect("performance input"),
        ))
        .expect_err("negative performance");
        assert_eq!(
            error.details["invalid_fields"],
            json!(["performance.fps_input"])
        );
    }

    #[test]
    fn stored_metric_projection_ignores_unknown_keys_and_keeps_nulls() {
        let health: Health = serde_json::from_value(json!({
            "storage": {"usage_percent": 0, "arbitrary": "secret"},
            "media": {"preview": "https://cdn.example.test/private.jpg"}
        }))
        .expect("stored health");
        let value = serde_json::to_value(health).expect("health json");
        assert_eq!(value["storage"]["usage_percent"], json!(0.0));
        assert!(value["storage"].get("arbitrary").is_none());
        assert!(value.get("media").is_none());
        assert_eq!(value["gpu"], Value::Null);

        let snapshot: DeviceSnapshot = serde_json::from_value(json!({
            "captured_at": "2026-09-16T18:07:11Z",
            "storage": {"usage_percent": 79.1},
            "payload": {"private": true}
        }))
        .expect("stored snapshot");
        let value = serde_json::to_value(snapshot).expect("snapshot json");
        assert_eq!(value["captured_at"], json!("2026-09-16T18:07:11Z"));
        assert!(value.get("payload").is_none());
    }
}
