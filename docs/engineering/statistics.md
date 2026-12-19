# Статистика CONTROL: API, семантика и входные данные

## Расположение кода

- `migrations/0012_statistics.sql` — входные таблицы источников и таблицы неизменяемых срезов.
- `src/domain/statistics.rs` — DTO под `StatisticsModels.kt` (camelCase), время/часовые пояса, DST, лимиты.
- `src/application/statistics/` — каталог, агрегация, срезы, детализация и экспорт.
- `src/infrastructure/statistics_repository.rs`, `src/infrastructure/statistics_export.rs`,
  `src/infrastructure/queries/statistics.rs` — SQL и сборка XLSX.
- `src/transport/statistics.rs` — HTTP-маршруты и плоский формат ошибок.
- `tests/test_statistics.py` — HTTP-интеграционная проверка всех четырёх эндпоинтов.

## HTTP API

Все ответы, включая ошибки, отдают `Cache-Control: no-store`.

| Метод и путь | Назначение |
| --- | --- |
| `GET /api/v1/statistics/catalog` | `StatisticsCatalog`: компании с действующим `REPORTS_READ`, исторические места/камеры, типы, `canOpenEvents`, `canExport`, `localDate`. |
| `POST /api/v1/statistics/snapshots` | Тело `StatisticsQuery` (`primary`, `comparison`). Возвращает `StatisticsSnapshot` с непрозрачным ID. |
| `GET /api/v1/statistics/snapshots/{id}/details` | Параметры `comparison=true\|false`, `row`, необязательный `cursor`. Возвращает `StatisticsDetails`. |
| `GET /api/v1/statistics/snapshots/{id}/export` | XLSX (`application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`). |

Поля JSON совпадают со свойствами Kotlin-моделей (`comparableDays`, `unknownReview`,
`companyIds`, `canOpenEvents`, `parentId`, `nextCursor` и т. д.). Даты — ISO 8601,
`localDate` и подписи дней — `YYYY-MM-DD`.

Права и повторная авторизация:

- Каталог показывает только компании, где у пользователя есть эффективный `REPORTS_READ`
  (через общую модель доступа, включая членства, роли, вендорные права и support grants).
  `canOpenEvents` требует `EVENTS_READ`; `canExport` — `REPORTS_READ`, `REPORTS_EXPORT`
  и `EVENTS_READ`. `localDate` всех компаний вычисляется на один серверный момент.
- Создание среза проверяет `REPORTS_READ` по каждой компании обеих выборок. Если источник
  хотя бы одной компании помечен недоступным, весь запрос возвращает `503` без создания ID.
- Детализация повторно проверяет `REPORTS_READ` по всем компаниям среза; достаточно этого
  права, `EVENTS_READ` не требуется. Экспорт повторно проверяет `REPORTS_READ`,
  `REPORTS_EXPORT` и `EVENTS_READ` по всем компаниям обеих выборок.
- ID среза привязан к пользователю: чужая или неизвестная запись даёт `404`. Отозванный
  доступ — `403`, истёкший срез — `410 SNAPSHOT_EXPIRED`. Строка разбивки принадлежит
  срезу и стороне (`primary`/`comparison`); курсор подписан HMAC и привязан к пользователю,
  срезу, стороне, строке и смещению (`400 CURSOR_INVALID`).

Ошибки эндпоинтов статистики плоские: `error` и `error_code` (одинаковый машинный код),
`message`, всегда массив `invalid_fields`, а при ограничении компании — объект `restriction`
с полем `type` и известными полями ограничения. Для `401` добавляется `WWW-Authenticate: Bearer`.

## Входные таблицы внешних источников

Миграция `0012_statistics.sql` добавляет только входные таблицы; значения не выдумываются.
Заполнение выполняет доверенный внешний ingestion-процесс. Ссылочная целостность требует
существующих компаний, а для привязки типов — строк `event_types`.

### Доступность источника

`statistics_source_status(company_id PRIMARY KEY, available boolean NOT NULL DEFAULT true,
reason text, updated_at timestamptz)`.

- Отсутствие строки для компании трактуется как `available = true`.
- Явное `available = false` у любой компании основной или сравнительной выборки приводит
  к `503 STATISTICS_SOURCE_UNAVAILABLE` при создании среза; срез не создаётся.

### Наблюдение, объём и частичные пробелы

`statistics_observation_days(company_id, local_date, location_id, device_id, coverage)`,
PK `(company_id, local_date, location_id, device_id)`, `coverage IN ('COMPLETE','PARTIAL')`.

Строка подтверждает наблюдение камеры в историческом месте за местные сутки компании.
Нет строки — нет подтверждённого наблюдения. `COMPLETE` означает полный локальный день
(включая 23/24/25 часов в дни перехода DST); `PARTIAL` — известный пробел. Для полного дня
часовые строки не обязательны; для частичного дня подтверждёнными считаются только часы
из `statistics_observation_hours`.

`statistics_observation_volumes(company_id, local_date, location_id, device_id,
direction, volume, unit)`, PK включает `direction`, `direction IN ('SAFETY','QUALITY')`,
`volume >= 0`. Объём относится к тем же компаниям, датам, местам и камерам, что и события;
типы событий объём не сужают. `SAFETY` — камеро-часы, `QUALITY` — проверенные изделия.
Если внутри выборки объёмы отсутствуют, сумма равна нулю или единицы `unit` различаются,
сервер не заполняет `volume` и `unit`.

`statistics_observation_hours(company_id, local_date, hour, occurrence, location_id,
device_id)`, `hour 0..23`, `occurrence 1..2`. Строка отмечает подтверждённый камеро-час.
`occurrence = 2` используется для повторного местного часа при переводе часов назад;
несуществующий час при переводе вперёд остаётся разрывом (`count: null`).

### Коэффициенты и направления

`statistics_event_weights(company_id, event_type_id, category_code, direction, coefficient,
version, valid_from, valid_to)`, PK `(company_id, event_type_id, category_code, direction,
valid_from)`, `coefficient IS NULL OR coefficient >= 0`, `valid_to IS NULL OR valid_to >
valid_from`.

Для неошибочного события выбирается версия с `valid_from <= occurred_at` и
`valid_to IS NULL OR occurred_at < valid_to`. Направление события задаётся наличием строк:
строка в `SAFETY`/`QUALITY` означает участие события в соответствующем направлении.
Вес считается неизвестным, если у события нет ни одной строки веса, выбрана строка с
`coefficient NULL`, либо для существующего направления нет действующей версии на момент
события. Неизвестный вес хотя бы одного учитываемого события даёт `points: null` и
`complete: false` для затронутого направления и стороны; известные веса дают `complete:
true` даже без объёма.

### Соответствие типов между компаниями

`statistics_type_groups(canonical_id PRIMARY KEY, label)` и
`statistics_type_mappings(company_id, event_type_id, canonical_id)`, PK
`(company_id, event_type_id)`, FK на `event_types(company_id, id)`.

Объединение типов разных компаний происходит только при явной строке соответствия.
Неотображённый тип получает локальный ID каталога `l:<company>:<event_type_id>` и не
сливается с одноимённым типом другой компании. Отображённая группа получает ID
`t:<canonical_id>` и объединяет компании только из подтверждённых строк.

### Пример загрузки

```sql
-- Отключить компанию на время недоступности источника (включить: available = true).
INSERT INTO statistics_source_status(company_id, available, reason)
VALUES ($1, false, 'collector outage')
ON CONFLICT (company_id) DO UPDATE
SET available = excluded.available, reason = excluded.reason,
    updated_at = clock_timestamp();

-- Подтверждённые сутки, объёмы и частично подтверждённый час.
INSERT INTO statistics_observation_days(company_id, local_date, location_id, device_id, coverage)
VALUES ($1, $2, $3, $4, 'COMPLETE')
ON CONFLICT (company_id, local_date, location_id, device_id)
DO UPDATE SET coverage = excluded.coverage;

INSERT INTO statistics_observation_volumes(
    company_id, local_date, location_id, device_id, direction, volume, unit
) VALUES ($1, $2, $3, $4, 'SAFETY', $5, 'CAMERA_HOURS')
ON CONFLICT (company_id, local_date, location_id, device_id, direction)
DO UPDATE SET volume = excluded.volume, unit = excluded.unit;

INSERT INTO statistics_observation_hours(
    company_id, local_date, hour, occurrence, location_id, device_id
) VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT DO NOTHING;

-- Версия коэффициента на интервал времени; coefficient = NULL означает неизвестный вес.
INSERT INTO statistics_event_weights(
    company_id, event_type_id, category_code, direction, coefficient, version,
    valid_from, valid_to
) VALUES ($1, $2, $3, 'SAFETY', $4, $5, $6, $7);

-- Явное подтверждение соответствия типов двух компаний.
INSERT INTO statistics_type_groups(canonical_id, label) VALUES ($1, $2);
INSERT INTO statistics_type_mappings(company_id, event_type_id, canonical_id)
VALUES ($3, $4, $1);
```

## Семантика расчёта

- Границы периода задаются в местной дате каждой компании (`business_timezone`). Дата
  события определяется по `occurred_at`, а не по `received_at`. Для повторного местного
  часа различаются `occurrence = 1` и `2`; на месте пропущенного часа остаётся `null`.
- `total` включает все события, в том числе ошибочные; они остаются в командном статусе.
  Разбивка (`TYPES`, `PLACES`, `COMBINATIONS`) и оценки исключают ошибочные события.
  Статус просмотра берётся из активной версии `event_versions` на момент среза:
  `ACKNOWLEDGED` → `reviewed`, `NEW` → `pending`, `LEGACY_UNKNOWN` → `unknownReview`.
- Место события — историческое `events.location_id`; камера — `events.device_id` независимо
  от её текущего места. Пустые списки мест/камер означают весь охват. Явно выбранные места
  и камеры объединяются по «OR», типы сужают выборку по «AND». Значения фильтров проверяются
  на принадлежность компаниям соответствующей выборки.
- Строка типа содержит коды исходных `event_type_id` в `codes`.
- `COMPLETE` — все выбранные компании и даты периода полностью наблюдены в рамках фильтра;
  `PARTIAL` — наблюдение есть, но есть известные пробелы; `NOT_OBSERVED` — подтверждённого
  наблюдения нет; `NO_MATCHES` — данные за период есть, но активные фильтры ничего не нашли.
  Подтверждённое полное наблюдение без событий даёт `COMPLETE` и `total = 0`. Для
  `NOT_OBSERVED`/`NO_MATCHES` карточка не заполняется нулём (`total = null`).
- Точки `daily` содержат все даты периода; точки `hourly` формируются для однодневной
  выборки, включая повторные часы DST. Отсутствие подтверждённых данных даёт разрыв
  (`count: null`).
- `points` — сумма коэффициентов версий на момент события. `volume`/`unit` заполняются
  только при положительном совместимом объёме в том же охвате; клиент делит `points` на
  `volume` только при сопоставимом положительном объёме с обеих сторон, иначе показывает
  сумму баллов.
- Пары сопоставимых дней строятся по порядку дат, только при одинаковых фильтрах вне дат.
  Пара учитывается, если обе даты уже завершены в местном времени всех выбранных компаний
  и обе даты имеют полный охват (`COMPLETE`) у каждой компании. `comparableDays` — число
  таких пар; при положительном числе обе стороны получают `comparableTotal` по своим
  датам пар, при нуле — `null`.
- Срез материализуется в одной транзакции `REPEATABLE READ` согласованно по компаниям:
  сохраняются исходные строки событий, подписи/метаданные, текущие версии статусов,
  разбивка и результаты. Детализация и экспорт читают только сохранённый срез.
- TTL среза — 30 минут; фоновая очистка удаляет истёкшие срезы и каскадно их строки.

## Ограничения

- Максимальная длительность периода выборки — 3660 календарных дней.
- Максимум строк событий в срезе (суммарно по двум выборкам) — 250 000; превышение —
  `422 SNAPSHOT_TOO_LARGE`.
- Страница детализации — 100 событий; `byDay` и `byCamera` считаются по всему срезу строки.
- Экспорт: не более 250 000 строк и 100 000 000 байт (клиентский лимит 100 МиБ); превышение —
  `422 EXPORT_LIMIT_EXCEEDED`. Книга собирается в `spawn_blocking`.
- Книга XLSX содержит листы `Parameters`, `Summary`, `Dynamics`, `Breakdown`, `Events`;
  листы `Dynamics` и `Breakdown` содержат встроенные редактируемые диаграммы Excel,
  привязанные к диапазонам ячеек. ID и значения справочников записываются текстовыми
  ячейками; параметры, разбивка и число строк событий соответствуют сохранённому срезу.
