#!/usr/bin/env python3
"""Read-only acceptance checks for the Control company audit API."""

import argparse
import json
import os
import sys
from datetime import datetime
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener


class CheckFailed(Exception):
    pass


class RejectRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def require(condition, message):
    if not condition:
        raise CheckFailed(message)


def parse_instant(value):
    try:
        instant = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        raise CheckFailed("Некорректная отметка времени в запросе или ответе") from None
    require(instant.utcoffset() is not None, "Время должно включать часовой пояс")
    return instant


def error_code(body):
    return body.get("error", body.get("error_code"))


class AuditApi:
    def __init__(self, base_url, timeout):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout
        self.opener = build_opener(RejectRedirects())

    def request(self, company, suffix, token, *, query=(), status=200, code=None, label):
        url = f"{self.base_url}/api/v1/companies/{quote(company, safe='')}/audit/{suffix}"
        if query:
            url += "?" + urlencode(query)
        headers = {
            "Authorization": f"Bearer {token}",
            "Accept": "application/json",
            "Cache-Control": "no-store",
        }
        try:
            response = self.opener.open(Request(url, headers=headers), timeout=self.timeout)
        except HTTPError as error:
            response = error
        except (URLError, TimeoutError, OSError):
            raise CheckFailed(f"{label}: ошибка соединения со стендом") from None
        with response:
            require(response.status == status, f"{label}: ожидался HTTP {status}, получен {response.status}")
            directives = response.headers.get_all("Cache-Control", [])
            require(
                any(item.strip().lower() == "no-store" for header in directives for item in header.split(",")),
                f"{label}: нет Cache-Control: no-store",
            )
            require(response.headers.get_content_type() == "application/json", f"{label}: нет JSON Content-Type")
            try:
                payload = json.load(response)
            except (ValueError, UnicodeError):
                raise CheckFailed(f"{label}: некорректное тело JSON") from None
            require(isinstance(payload, dict), f"{label}: ожидался объект JSON")
            if status >= 400:
                key = error_code(payload)
                require(isinstance(key, str) and key, f"{label}: отсутствует машинный код ошибки")
                if code is not None:
                    require(key == code, f"{label}: не совпал машинный код ошибки")
                require(
                    not any(field in payload for field in ("items", "actor", "target", "changes")),
                    f"{label}: тело ошибки содержит поля данных аудита",
                )
        return payload


def page_items(page, label):
    items = page.get("items")
    cursor = page.get("next_cursor")
    require("next_cursor" in page and (cursor is None or isinstance(cursor, str) and cursor),
            f"{label}: некорректный next_cursor")
    require(isinstance(items, list) and all(isinstance(item, dict) for item in items),
            f"{label}: некорректный массив items")
    return items, cursor


def event_item(item, start, end):
    for key in ("event_id", "action_code", "occurred_at"):
        require(isinstance(item.get(key), str) and item[key], f"Запись: отсутствует {key}")
    moment = parse_instant(item["occurred_at"])
    require(start <= moment < end, "Запись вышла за пределы периода")
    return moment


def check(args, reader, denied):
    api = AuditApi(args.base_url, args.timeout)
    read = args.company
    period = [("from", args.start), ("to_exclusive", args.end)]
    start, end = parse_instant(args.start), parse_instant(args.end)
    require(start < end, "Верхняя граница должна быть позже нижней")
    event_route = "events/" + quote(args.event, safe="")
    foreign_route = "events/" + quote(args.foreign_event, safe="")

    initial = api.request(read, "events", reader, query=period + [("limit", 1)], label="Первая страница")
    first, cursor = page_items(initial, "Первая страница")
    require(initial.get("has_any_events") is True and len(first) == 1 and cursor,
            "Нужны минимум две записи за проверяемый период")
    later_query = period + [("limit", 1), ("cursor", cursor)]
    later_page = api.request(read, "events", reader, query=later_query, label="Следующая страница")
    later, _ = page_items(later_page, "Следующая страница")
    require(len(later) == 1 and first[0].get("event_id") != later[0].get("event_id"),
            "Курсор пропустил страницу или вернул уже показанную запись")
    require(event_item(first[0], start, end) >= event_item(later[0], start, end),
            "Нарушена сортировка по времени")
    repeated = api.request(read, "events", reader, query=later_query, label="Повтор страницы с тем же курсором")
    require(page_items(repeated, "Повтор страницы")[0] == later, "Повтор страницы изменил состав выдачи")
    api.request(args.foreign_company, "events", reader, query=later_query, status=422,
                code="INVALID_PAGINATION_CURSOR", label="Курсор событий другой компании")
    print("OK — период, порядок и повтор страницы, изоляция курсора событий")

    details = api.request(read, event_route, reader, query=period, label="Детали записи")
    event_item(details, start, end)
    require(details["event_id"] == args.event, "Сервер вернул другую запись")
    audience = period + [("employee_ids", args.employee), ("employee_ids", args.other_employee),
                         ("action_codes", details["action_code"])]
    api.request(read, event_route, reader, query=audience, label="Детали при активных совместимых фильтрах")
    api.request(read, event_route, reader, query=period + [("employee_ids", args.other_employee)], status=404,
                label="Детали вне активного фильтра")
    foreign = api.request(args.foreign_company, foreign_route, reader, query=period,
                          label="Запись второй компании в своей области")
    require(foreign.get("event_id") == args.foreign_event, "Во второй компании нужна известная тестовая запись")
    denied_foreign = api.request(read, foreign_route, reader, query=period, status=404,
                                 label="Чужие детали в первой компании")
    missing = api.request(read, "events/" + quote(args.missing_event, safe=""), reader,
                          query=period, status=404, label="Несуществующая запись")
    require(error_code(denied_foreign) == error_code(missing), "Чужая и отсутствующая записи различимы по коду")
    for route, query in (("events", period), (event_route, period), ("filter-options", [("kind", "actions")])):
        api.request(read, route, denied, query=query, status=403, label=f"Отказ без AUDIT_READ для {route}")
    print("OK — детали и фильтры, границы компании, отказ без AUDIT_READ, заголовок no-store")

    catalog = api.request(read, "filter-options", reader, query=[("kind", "actions")], label="Каталог действий")
    groups = catalog.get("groups")
    require(isinstance(groups, list) and groups, "Каталог должен содержать группы")
    codes = set()
    for group in groups:
        require(isinstance(group, dict) and isinstance(group.get("label"), str), "Группа без подписи")
        choices = group.get("items")
        require(isinstance(choices, list), "В группе нет массива items")
        for choice in choices:
            require(isinstance(choice, dict) and isinstance(choice.get("code"), str)
                    and isinstance(choice.get("label"), str), "Некорректный тип действия")
            codes.add(choice["code"])
    require(details["action_code"] in codes, "Тип тестовой записи отсутствует в каталоге")
    for kind in ("employees", "devices"):
        query = [("kind", kind), ("limit", 1)]
        options = api.request(read, "filter-options", reader, query=query, label=f"Варианты {kind}")
        options_first, options_cursor = page_items(options, f"Варианты {kind}")
        require(len(options_first) == 1 and options_cursor, f"Для {kind} нужны минимум два варианта")
        query_with_cursor = query + [("cursor", options_cursor)]
        next_options = api.request(read, "filter-options", reader, query=query_with_cursor,
                                   label=f"Продолжение поиска {kind}")
        options_next, _ = page_items(next_options, f"Продолжение поиска {kind}")
        require(len(options_next) == 1, f"Поиск {kind} пропустил следующую страницу")
        for item in options_first + options_next:
            require(isinstance(item.get("id"), str) and item["id"] and isinstance(item.get("label"), str),
                    f"Вариант {kind} должен иметь ID и подпись")
        require(options_first[0]["id"] != options_next[0]["id"], f"Повтор варианта {kind} между страницами")
        api.request(read, "filter-options", reader, query=query_with_cursor + [("q", "audit-smoke-other-query")],
                    status=422, code="INVALID_PAGINATION_CURSOR", label=f"Курсор {kind} с другим запросом")
        other_kind = "devices" if kind == "employees" else "employees"
        api.request(read, "filter-options", reader, query=[("kind", other_kind), ("cursor", options_cursor)],
                    status=422, code="INVALID_PAGINATION_CURSOR", label=f"Курсор {kind} с другим видом участника")
        api.request(args.foreign_company, "filter-options", reader, query=query_with_cursor,
                    status=422, code="INVALID_PAGINATION_CURSOR", label=f"Курсор {kind} другой компании")
    print("OK — каталог действий, курсоры сотрудников и устройств, ограничения курсоров")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-url", required=True, help="Адрес тестового API без суффикса /api/v1")
    parser.add_argument("--company", required=True)
    parser.add_argument("--foreign-company", required=True)
    parser.add_argument("--event", required=True, help="Запись первой компании с известным сотрудником")
    parser.add_argument("--foreign-event", required=True, help="Запись второй компании за тот же период")
    parser.add_argument("--missing-event", required=True, help="Несуществующий ID в формате сервера")
    parser.add_argument("--employee", required=True, help="Участник указанной записи")
    parser.add_argument("--other-employee", required=True, help="Сотрудник той же компании вне указанной записи")
    parser.add_argument("--from", dest="start", required=True)
    parser.add_argument("--to-exclusive", dest="end", required=True)
    parser.add_argument("--timeout", type=float, default=15)
    args = parser.parse_args()
    base = urlsplit(args.base_url)
    if base.username or base.password or base.query or base.fragment or not base.hostname:
        parser.error("base-url должен быть адресом без учётных данных, query и fragment")
    if base.scheme != "https" and not (base.scheme == "http" and base.hostname in {"127.0.0.1", "::1", "localhost"}):
        parser.error("используйте HTTPS для стенда или HTTP для локального мока")
    if args.company == args.foreign_company or args.employee == args.other_employee:
        parser.error("компании и сотрудники в парах должны различаться")
    if len({args.event, args.foreign_event, args.missing_event}) != 3 or args.timeout <= 0:
        parser.error("нужны три разных ID событий и положительный timeout")
    reader, denied = os.getenv("AUDIT_READ_TOKEN"), os.getenv("AUDIT_DENIED_TOKEN")
    if not reader or not denied or reader == denied:
        parser.error("передайте разные AUDIT_READ_TOKEN и AUDIT_DENIED_TOKEN через окружение")
    try:
        check(args, reader, denied)
    except (CheckFailed, ValueError, TypeError) as error:
        print(f"FAIL — {error}", file=sys.stderr)
        return 1
    print("HTTP-проверки аудита прошли")
    return 0


if __name__ == "__main__":
    sys.exit(main())
