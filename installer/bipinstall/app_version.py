"""The release this installer belongs to: the number of VERSION at the private repository's root, written here too.

VERSION itself is not exported (scripts/public-paths.txt) and a place installs and updates from the public repository,
so nothing that runs on a place reads it (17/12: the 1.3 pre-test stopped every new place at step 5 on « Cannot check
the version of this install »). `scripts/app-version bump` writes both; `scripts/app-version check` refuses when they
differ (testflight.sh and play-upload.py run it before shipping).
"""

VERSION = "1.3.2"
