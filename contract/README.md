# OxidePM Web View API fixtures

`PINNED` records the observed adapter commit followed by each upstream
path. The schema bytes in `schemas/` come from that commit and retain
the adapter's [Apache 2.0 license](LICENSE-APACHE) and attribution.

Fixtures exercise the lane source record and lane status document, machine
and agent source files, the reported presence document, the item source and
response, and question and answer records and the question response. Some
upstream schemas cover only the source object within a response. The fixtures
follow the shape and version rules of each schema.

`scripts/contract-drift.sh <checkout> <ref>` checks for additions, removals,
and changed schema bytes at a supplied Git revision. The test suite validates the
synthetic fixtures and their pins offline. Set `FLEET_VIEW_SCHEMA_SRC` to
the adapters checkout to compare both the pinned revision and its local
`origin/main` ref. Use `scripts/pin-view-schema.sh <checkout> <ref>` to
update the pin and checksums when taking a contract update.
