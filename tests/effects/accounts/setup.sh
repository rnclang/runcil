useradd --create-home --uid 2200 former
# The day comes from SOURCE_DATE_EPOCH of the machine.
grep -q '^former:[^:]*:20454:' /etc/shadow
