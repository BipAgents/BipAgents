CREATE TABLE lab_profile_origin(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    agent TEXT NOT NULL, origin TEXT NOT NULL, born INTEGER NOT NULL CHECK(born>0)
);
CREATE TABLE lab_migration(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), phase TEXT NOT NULL,
    generation INTEGER NOT NULL, dirty INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE lab_repair_keys(name TEXT, pk TEXT, PRIMARY KEY(name,pk));
CREATE TABLE lab_import_gaps(name TEXT, pk TEXT, PRIMARY KEY(name,pk));
