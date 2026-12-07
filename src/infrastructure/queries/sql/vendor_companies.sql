SELECT
    id,
    name,
    created_at,
    CASE
        WHEN
            restriction IS NOT NULL
            OR (
                expires_at IS NOT NULL
                AND expires_at < (clock_timestamp() AT TIME ZONE business_timezone)::date
            )
            THEN 'RESTRICTED'
        ELSE 'ACTIVE'
    END status,
    business_timezone,
    max_employees,
    (
        SELECT count(*)::int
        FROM memberships m
        WHERE
            m.company_id = companies.id
            AND m.manual_state = 'ACTIVE'
            AND (
                m.expires_at IS NULL
                OR m.expires_at >= (
                    clock_timestamp() AT TIME ZONE companies.business_timezone
                )::date
            )
    ) AS active_employees_count
FROM companies
WHERE
    ($1::text IS NULL OR strpos(lower(name), lower($1)) > 0)
    AND (
        $2 = 'ALL'
        OR (
            restriction IS NOT NULL
            OR (
                expires_at IS NOT NULL
                AND expires_at < (clock_timestamp() AT TIME ZONE business_timezone)::date
            )
        ) = ($2 = 'RESTRICTED')
    )
    AND (
        $3::uuid IS NULL OR ($4 = 'NAME_ASC' AND (name, id) > ($5::text, $3))
        OR ($4 = 'CREATED_DESC' AND (created_at, id) < ($6::timestamptz, $3))
    )
ORDER BY
    CASE WHEN $4 = 'NAME_ASC' THEN name END ASC, CASE WHEN $4 = 'NAME_ASC' THEN id END ASC,
    CASE WHEN $4 = 'CREATED_DESC' THEN created_at END DESC, id DESC
LIMIT $7
