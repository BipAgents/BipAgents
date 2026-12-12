CREATE TABLE lab_native_profiles(
    agent TEXT PRIMARY KEY NOT NULL,
    origin TEXT NOT NULL UNIQUE,
    born INTEGER NOT NULL CHECK(born>0)
);
-- A registration is permanent, even when the profile later disappears.
CREATE TRIGGER native_profile_unique BEFORE INSERT ON lab_native_profiles
WHEN EXISTS(SELECT 1 FROM lab_native_profiles
            WHERE agent=NEW.agent OR origin=NEW.origin OR rowid=NEW.rowid)
BEGIN SELECT RAISE(ABORT,'profile already registered'); END;
CREATE TRIGGER native_profile_keep BEFORE DELETE ON lab_native_profiles
BEGIN SELECT RAISE(ABORT,'profile registration is permanent'); END;
CREATE TRIGGER native_profile_identity BEFORE UPDATE ON lab_native_profiles
BEGIN SELECT RAISE(ABORT,'immutable profile origin'); END;
