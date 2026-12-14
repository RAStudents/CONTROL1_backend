//! Company audit catalog, safe detail projection and cursor-independent wire rules.
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

pub(crate) const DEFAULT_LIMIT: i64 = 50;
pub(crate) const MAX_LIMIT: i64 = 100;
pub(crate) const CATALOG_TTL_SECONDS: i64 = 900;

#[derive(Clone, Copy)]
pub(crate) struct ActionDef {
    pub(crate) code: &'static str,
    pub(crate) group: &'static str,
    pub(crate) title: &'static str,
    pub(crate) label: &'static str,
}

pub(crate) const ACTIONS: &[ActionDef] = &[
    ActionDef {
        code: "EMPLOYEE_CREATED",
        group: "Сотрудники и права",
        title: "Добавлен сотрудник",
        label: "Добавление сотрудника",
    },
    ActionDef {
        code: "EMPLOYEE_STATUS_CHANGED",
        group: "Сотрудники и права",
        title: "Изменён статус сотрудника",
        label: "Изменение статуса",
    },
    ActionDef {
        code: "ROLE_CHANGED",
        group: "Сотрудники и права",
        title: "Изменены права сотрудника",
        label: "Изменение прав",
    },
    ActionDef {
        code: "MEMBERSHIP_CREATED",
        group: "Сотрудники и права",
        title: "Сотрудник добавлен в компанию",
        label: "Добавление сотрудника",
    },
    ActionDef {
        code: "MEMBERSHIP_UPDATED",
        group: "Сотрудники и права",
        title: "Изменены данные сотрудника",
        label: "Изменение сотрудника",
    },
    ActionDef {
        code: "MEMBERSHIP_SUSPENDED",
        group: "Сотрудники и права",
        title: "Доступ сотрудника приостановлен",
        label: "Приостановка доступа",
    },
    ActionDef {
        code: "MEMBERSHIP_RESUMED",
        group: "Сотрудники и права",
        title: "Доступ сотрудника возобновлён",
        label: "Возобновление доступа",
    },
    ActionDef {
        code: "MEMBERSHIP_TRANSFERRED",
        group: "Сотрудники и права",
        title: "Членство сотрудника передано",
        label: "Передача членства",
    },
    ActionDef {
        code: "MEMBERSHIP_DELETED",
        group: "Сотрудники и права",
        title: "Сотрудник удалён из компании",
        label: "Удаление сотрудника",
    },
    ActionDef {
        code: "DEVICE_ENROLLED",
        group: "Устройства",
        title: "Устройство поставлено на учёт",
        label: "Постановка на учёт",
    },
    ActionDef {
        code: "DEVICE_SETTINGS_CHANGED",
        group: "Устройства",
        title: "Изменены настройки устройства",
        label: "Изменение настроек",
    },
    ActionDef {
        code: "DEVICE_DECOMMISSIONED",
        group: "Устройства",
        title: "Устройство выведено из эксплуатации",
        label: "Вывод из эксплуатации",
    },
    ActionDef {
        code: "DEVICE_THRESHOLDS_UPDATED",
        group: "Устройства",
        title: "Изменены пороги устройства",
        label: "Изменение порогов",
    },
    ActionDef {
        code: "INCIDENT_ACKNOWLEDGED",
        group: "Инциденты",
        title: "Инцидент подтверждён",
        label: "Подтверждение инцидента",
    },
    ActionDef {
        code: "EVENT_MARKED_ERRONEOUS",
        group: "Инциденты",
        title: "Событие отмечено ошибочным",
        label: "Отметка события ошибочным",
    },
    ActionDef {
        code: "EVENT_REVIEW_DENIED",
        group: "Инциденты",
        title: "Отказано в проверке события",
        label: "Отказ в проверке события",
    },
    ActionDef {
        code: "COMPANY_CREATED",
        group: "Компания",
        title: "Компания создана",
        label: "Создание компании",
    },
    ActionDef {
        code: "COMPANY_UPDATED",
        group: "Компания",
        title: "Изменены параметры компании",
        label: "Изменение компании",
    },
    ActionDef {
        code: "COMPANY_FROZEN",
        group: "Компания",
        title: "Компания заморожена",
        label: "Заморозка компании",
    },
    ActionDef {
        code: "COMPANY_UNFROZEN",
        group: "Компания",
        title: "Компания разморожена",
        label: "Разморозка компании",
    },
    ActionDef {
        code: "SUPPORT_GRANT_CREATED",
        group: "Поддержка",
        title: "Выдан грант технической поддержки",
        label: "Выдача гранта поддержки",
    },
    ActionDef {
        code: "SUPPORT_GRANT_UPDATED",
        group: "Поддержка",
        title: "Изменён грант технической поддержки",
        label: "Изменение гранта поддержки",
    },
    ActionDef {
        code: "SUPPORT_GRANT_REVOKED",
        group: "Поддержка",
        title: "Отозван грант технической поддержки",
        label: "Отзыв гранта поддержки",
    },
    ActionDef {
        code: "SUPPORT_BILLING_OVERRIDE_CHANGED",
        group: "Поддержка",
        title: "Изменено разрешение биллинга",
        label: "Изменение разрешения биллинга",
    },
    ActionDef {
        code: "EVENTS_EXPORT_REQUESTED",
        group: "Отчёты",
        title: "Запрошен экспорт событий",
        label: "Запрос экспорта",
    },
    ActionDef {
        code: "EXPORT_ACCESS_REVOKED",
        group: "Отчёты",
        title: "Экспорт остановлен из-за отзыва доступа",
        label: "Остановка экспорта",
    },
    ActionDef {
        code: "STREAM_ACCESS_DENIED",
        group: "Безопасность",
        title: "Отказано в доступе к потоку событий",
        label: "Отказ доступа к потоку",
    },
];

pub(crate) fn action_def(code: &str) -> Option<&'static ActionDef> {
    ACTIONS.iter().find(|action| action.code == code)
}

pub(crate) fn action_catalog() -> Value {
    let mut groups: Vec<Value> = Vec::new();
    for action in ACTIONS {
        if let Some(group) = groups
            .iter_mut()
            .find(|group| group["label"] == json!(action.group))
        {
            if let Some(items) = group["items"].as_array_mut() {
                items.push(json!({"code": action.code, "label": action.label}));
            }
        } else {
            groups.push(json!({
                "label": action.group,
                "items": [{"code": action.code, "label": action.label}],
            }));
        }
    }
    json!({"groups": groups})
}

fn participant(
    kind: Option<&str>,
    id: Option<&str>,
    name: Option<&str>,
    default_kind: &str,
) -> Value {
    if id.is_none() && name.is_none() {
        return Value::Null;
    }
    let raw_kind = kind
        .filter(|value| !value.is_empty())
        .unwrap_or(default_kind);
    let kind = match raw_kind {
        "EMPLOYEE" | "DEVICE" | "SYSTEM" | "INCIDENT" | "UNKNOWN" => raw_kind,
        _ => "UNKNOWN",
    };
    let mut value = Map::new();
    value.insert("type".to_owned(), json!(kind));
    if let Some(id) = id.filter(|value| !value.is_empty()) {
        value.insert("id".to_owned(), json!(id));
    }
    if let Some(name) = name.filter(|value| !value.is_empty()) {
        value.insert("name".to_owned(), json!(name));
    }
    Value::Object(value)
}

pub(crate) struct EventRow<'a> {
    pub(crate) event_id: &'a str,
    pub(crate) occurred_at: DateTime<Utc>,
    pub(crate) action_code: &'a str,
    pub(crate) actor_type: &'a str,
    pub(crate) actor_id: Option<&'a str>,
    pub(crate) actor_name: Option<&'a str>,
}

fn event_prefix(event: &EventRow<'_>) -> Map<String, Value> {
    let action = action_def(event.action_code);
    let mut value = Map::new();
    value.insert("event_id".to_owned(), json!(event.event_id));
    value.insert("occurred_at".to_owned(), json!(event.occurred_at));
    value.insert("action_code".to_owned(), json!(event.action_code));
    value.insert(
        "group".to_owned(),
        action.map_or(Value::Null, |action| json!(action.group)),
    );
    value.insert(
        "title".to_owned(),
        action.map_or(Value::Null, |action| json!(action.title)),
    );
    value.insert(
        "actor".to_owned(),
        participant(
            Some(event.actor_type),
            event.actor_id,
            event.actor_name,
            "EMPLOYEE",
        ),
    );
    value
}

pub(crate) fn list_event(event: &EventRow<'_>) -> Value {
    Value::Object(event_prefix(event))
}

pub(crate) fn detail_event(
    event: &EventRow<'_>,
    target_type: Option<&str>,
    target_id: Option<&str>,
    target_name: Option<&str>,
    details: &Value,
) -> Value {
    let mut value = event_prefix(event);
    value.insert(
        "target".to_owned(),
        participant(target_type, target_id, target_name, "UNKNOWN"),
    );
    value.insert(
        "text".to_owned(),
        safe_text(event, target_name.or(target_id)),
    );
    value.insert(
        "changes".to_owned(),
        Value::Array(safe_changes(event.action_code, details)),
    );
    Value::Object(value)
}

fn safe_text(event: &EventRow<'_>, target: Option<&str>) -> Value {
    let Some(action) = action_def(event.action_code) else {
        return Value::Null;
    };
    let actor = event
        .actor_name
        .filter(|name| !name.is_empty())
        .or(event.actor_id)
        .unwrap_or("Сотрудник");
    let target = target.filter(|name| !name.is_empty()).unwrap_or("объект");
    let text = match event.action_code {
        "EMPLOYEE_CREATED" => format!("{actor} добавил(а) сотрудника {target}."),
        "EMPLOYEE_STATUS_CHANGED" => {
            format!("{actor} изменил(а) статус сотрудника {target}.")
        }
        "ROLE_CHANGED" => format!("{actor} изменил(а) права {target}."),
        "DEVICE_ENROLLED" => format!("{actor} поставил(а) устройство {target} на учёт."),
        "DEVICE_SETTINGS_CHANGED" => {
            format!("{actor} изменил(а) настройки устройства {target}.")
        }
        "DEVICE_DECOMMISSIONED" => {
            format!("{actor} вывел(а) устройство {target} из эксплуатации.")
        }
        "INCIDENT_ACKNOWLEDGED" => format!("{actor} подтвердил(а) инцидент {target}."),
        "EVENT_MARKED_ERRONEOUS" => {
            format!("{actor} отметил(а) событие {target} ошибочным.")
        }
        "MEMBERSHIP_CREATED" => format!("{actor} добавил(а) сотрудника {target}."),
        "MEMBERSHIP_UPDATED" => {
            format!("{actor} изменил(а) данные сотрудника {target}.")
        }
        "MEMBERSHIP_SUSPENDED" => {
            format!("{actor} приостановил(а) доступ сотрудника {target}.")
        }
        "MEMBERSHIP_RESUMED" => {
            format!("{actor} возобновил(а) доступ сотрудника {target}.")
        }
        "MEMBERSHIP_TRANSFERRED" => {
            format!("{actor} передал(а) членство сотрудника {target}.")
        }
        "MEMBERSHIP_DELETED" => format!("{actor} удалил(а) сотрудника {target}."),
        "DEVICE_THRESHOLDS_UPDATED" => {
            format!("{actor} изменил(а) пороги устройства {target}.")
        }
        "SUPPORT_GRANT_CREATED" => {
            format!("{actor} выдал(а) грант технической поддержки {target}.")
        }
        "SUPPORT_GRANT_UPDATED" => {
            format!("{actor} изменил(а) грант технической поддержки {target}.")
        }
        "SUPPORT_GRANT_REVOKED" => {
            format!("{actor} отозвал(а) грант технической поддержки {target}.")
        }
        _ => format!("{actor}: {}.", action.title),
    };
    Value::String(text)
}

fn sensitive_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase();
    normalized == "key"
        || [
            "password",
            "passwd",
            "secret",
            "token",
            "hash",
            "credential",
            "refresh",
            "session",
            "cookie",
            "otp",
            "salt",
            "authorization",
            "private_key",
            "api_key",
        ]
        .iter()
        .any(|marker| normalized.contains(marker))
}

fn field_label(key: &str) -> Option<&'static str> {
    let normalized = key.to_ascii_lowercase();
    match normalized.as_str() {
        "role" | "tenant_role" | "role_name" | "new_role" | "old_role" | "permissions"
        | "tenant_permissions" => Some("Набор прав"),
        "position" | "department" => Some("Подразделение"),
        "expires_at" | "access_expires_at" | "access_until" => Some("Срок доступа"),
        "status" | "manual_state" | "employee_status" | "account_status" => Some("Статус"),
        "full_name" | "employee_name" => Some("Имя сотрудника"),
        "device_name" => Some("Название устройства"),
        "name" => Some("Название"),
        "company_name" => Some("Название компании"),
        "company_id" => Some("Компания"),
        "outcome" => Some("Результат"),
        "business_timezone" => Some("Часовой пояс"),
        "max_employees" => Some("Лимит сотрудников"),
        "restriction" => Some("Ограничение"),
        "mode" => Some("Режим"),
        "support_permissions" => Some("Права поддержки"),
        "ticket_reference" => Some("Номер заявки"),
        "email" => Some("Email"),
        "previous_email" => Some("Предыдущий email"),
        "revoked_at" => Some("Время отзыва"),
        "until_at" => Some("Действует до"),
        "type" => Some("Тип"),
        "support_contact" => Some("Контакт поддержки"),
        "external_id" => Some("Внешний ID"),
        "location" | "location_id" | "location_name" => Some("Локация"),
        "health" => Some("Состояние"),
        "reason" => Some("Причина"),
        "thresholds" | "threshold" | "metrics" => Some("Пороги"),
        "include_media_links" => Some("Ссылки на медиа"),
        "allow_billing_override" => Some("Разрешение биллинга"),
        "global_permissions" => Some("Глобальные права"),
        _ => None,
    }
}

fn sensitive_label(key: &str) -> &'static str {
    let normalized = key.to_ascii_lowercase();
    if normalized.contains("password") || normalized.contains("passwd") {
        "Пароль"
    } else if normalized.contains("token") || normalized.contains("secret") {
        "Секрет доступа"
    } else if normalized.contains("credential") {
        "Учётные данные"
    } else {
        "Скрытое поле"
    }
}

fn field_rank(key: &str) -> usize {
    let normalized = key.to_ascii_lowercase();
    match normalized.as_str() {
        "role" | "tenant_role" | "role_name" | "new_role" | "old_role" | "permissions"
        | "tenant_permissions" => 0,
        "position" | "department" => 1,
        "expires_at" | "access_expires_at" | "access_until" => 2,
        "status" | "manual_state" | "employee_status" | "account_status" => 3,
        "full_name" | "employee_name" => 4,
        "name" | "device_name" => 5,
        "email" => 6,
        "location" | "location_id" | "location_name" => 7,
        "health" => 8,
        "reason" => 9,
        "thresholds" | "threshold" | "metrics" => 10,
        _ => 20,
    }
}

fn sorted_keys(map: &Map<String, Value>) -> Vec<&String> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_by(|left, right| {
        field_rank(left)
            .cmp(&field_rank(right))
            .then_with(|| left.cmp(right))
    });
    keys
}

fn sanitize_value(value: &Value) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_value).collect()),
        Value::Object(map) => {
            let mut sanitized = Map::new();
            for (key, child) in map {
                if !sensitive_key(key) {
                    sanitized.insert(key.clone(), sanitize_value(child));
                }
            }
            Value::Object(sanitized)
        }
    }
}

fn redacted(label: &str) -> Value {
    json!({"label": label, "values_redacted": true})
}

fn normalize_stored_null(key: &str, value: &Value) -> Value {
    let normalized = key.to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "position"
            | "expires_at"
            | "access_expires_at"
            | "access_until"
            | "restriction"
            | "until_at"
    ) && matches!(value, Value::String(text) if text == "null")
    {
        Value::Null
    } else {
        sanitize_value(value)
    }
}

fn is_boolean_field(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "allow_billing_override" | "include_media_links" | "credentials_requested"
    )
}

fn value_change(key: &str, label: &str, value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        if !is_boolean_field(key) && matches!(value, Value::Bool(_)) {
            return json!({"label": label});
        }
        return json!({"label": label, "after": normalize_stored_null(key, value)});
    };
    if map
        .get("values_redacted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || map
            .get("redacted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return redacted(label);
    }
    let mut change = Map::new();
    change.insert("label".to_owned(), json!(label));
    if let Some(before) = map.get("before") {
        change.insert("before".to_owned(), sanitize_value(before));
    }
    if let Some(after) = map.get("after") {
        change.insert("after".to_owned(), sanitize_value(after));
    }
    Value::Object(change)
}

fn changes_map(map: &Map<String, Value>) -> Vec<Value> {
    let mut changes = Vec::new();
    for key in sorted_keys(map) {
        if sensitive_key(key) {
            changes.push(redacted(sensitive_label(key)));
        } else if let Some(label) = field_label(key) {
            changes.push(value_change(key, label, &map[key]));
        }
    }
    changes
}

fn diff_maps(
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> Vec<Value> {
    let mut keys = Map::new();
    for map in [before, after].into_iter().flatten() {
        for key in map.keys() {
            keys.entry(key.clone()).or_insert(Value::Null);
        }
    }
    let mut changes = Vec::new();
    for key in sorted_keys(&keys) {
        if sensitive_key(key) {
            changes.push(redacted(sensitive_label(key)));
            continue;
        }
        let Some(label) = field_label(key) else {
            continue;
        };
        let before_value = before.and_then(|map| map.get(key));
        let after_value = after.and_then(|map| map.get(key));
        if before_value
            .zip(after_value)
            .is_some_and(|(old, new)| old == new)
        {
            continue;
        }
        let mut change = Map::new();
        change.insert("label".to_owned(), json!(label));
        if let Some(value) = before_value {
            change.insert("before".to_owned(), sanitize_value(value));
        }
        if let Some(value) = after_value {
            change.insert("after".to_owned(), sanitize_value(value));
        }
        changes.push(Value::Object(change));
    }
    changes
}

fn top_level_changes(map: &Map<String, Value>) -> Vec<Value> {
    let mut paired: Map<String, Value> = Map::new();
    for (key, value) in map {
        if let Some(field) = key.strip_prefix("before_") {
            let entry = paired.entry(field.to_owned()).or_insert_with(|| json!({}));
            if let Some(object) = entry.as_object_mut() {
                object.insert("before".to_owned(), value.clone());
            }
        } else if let Some(field) = key.strip_prefix("after_") {
            let entry = paired.entry(field.to_owned()).or_insert_with(|| json!({}));
            if let Some(object) = entry.as_object_mut() {
                object.insert("after".to_owned(), value.clone());
            }
        }
    }
    let mut changes = changes_map(&paired);
    for key in sorted_keys(map) {
        if key.starts_with("before_") || key.starts_with("after_") {
            continue;
        }
        if sensitive_key(key) {
            changes.push(redacted(sensitive_label(key)));
        } else if let Some(label) = field_label(key) {
            changes.push(value_change(key, label, &map[key]));
        }
    }
    changes
}

fn billing_override_changes(details: &Value) -> Vec<Value> {
    let label = field_label("allow_billing_override").unwrap_or("Разрешение биллинга");
    let mut change = Map::new();
    change.insert("label".to_owned(), json!(label));
    if let (Some(Value::Bool(previous)), Some(Value::Bool(current))) =
        (details.get("previous"), details.get("current"))
    {
        change.insert("before".to_owned(), json!(previous));
        change.insert("after".to_owned(), json!(current));
    }
    vec![Value::Object(change)]
}

pub(crate) fn safe_changes(action_code: &str, details: &Value) -> Vec<Value> {
    if action_code == "SUPPORT_BILLING_OVERRIDE_CHANGED" {
        return billing_override_changes(details);
    }
    let Some(map) = details.as_object() else {
        return Vec::new();
    };
    if let Some(changes) = map.get("changes").and_then(Value::as_object) {
        return changes_map(changes);
    }
    if let Some(changes) = map.get("changed_fields").and_then(Value::as_object) {
        return changes_map(changes);
    }
    let before = map.get("before").and_then(Value::as_object);
    let after = map.get("after").and_then(Value::as_object);
    if before.is_some() || after.is_some() {
        return diff_maps(before, after);
    }
    top_level_changes(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn billing_override_changes_only_expose_safe_booleans() {
        let visible = safe_changes(
            "SUPPORT_BILLING_OVERRIDE_CHANGED",
            &json!({"grant_id": "grant-1", "previous": false, "current": true}),
        );
        assert_eq!(
            visible,
            vec![json!({
                "label": "Разрешение биллинга",
                "before": false,
                "after": true,
            })]
        );

        let hidden = safe_changes(
            "SUPPORT_BILLING_OVERRIDE_CHANGED",
            &json!({
                "previous": "secret-previous",
                "current": {"nested": "secret-current"},
            }),
        );
        assert_eq!(hidden, vec![json!({"label": "Разрешение биллинга"})]);
        let encoded = serde_json::to_string(&hidden).unwrap();
        assert!(!encoded.contains("secret-previous"));
        assert!(!encoded.contains("secret-current"));
    }
}
