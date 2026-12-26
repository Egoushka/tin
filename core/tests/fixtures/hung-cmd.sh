#!/bin/sh
# Stands in for `cmd` hanging past its limit (core/src/backend.rs). Committed, never written by the test: a file that was just
# written can still be open for writing in another test thread's fork, and exec then fails with "Text file busy".
exec sleep 10
