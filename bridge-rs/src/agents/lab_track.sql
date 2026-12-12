CREATE TRIGGER guard_{table}_{operation} BEFORE {operation} ON "{table}"
    WHEN NOT EXISTS (SELECT 1 FROM lab_migration WHERE singleton=1
                     AND phase='active' AND generation={generation})
    BEGIN SELECT RAISE(ABORT,'maintenance'); END;
CREATE TRIGGER repair_{table}_{operation} AFTER {operation} ON "{table}"
    BEGIN
        UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND dirty=0;
        {changes}
    END;
