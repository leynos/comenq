# Migration guide: v0.4.0 to v0.5.0

## Who should read this

Anyone who polls the daemon from a script, and anyone who upgrades `comenq` and
`comenqd` separately. This release adds `comenq isdone`, a one-shot check for
whether a queued comment request has completed.

## Impact at a glance

| Item                                    | Obligation         |
| --------------------------------------- | ------------------ |
| Update `comenqd` before using the check | Required if called |
| Replace polling built on `list`         | Optional           |

_Table 1: changes by obligation._

## 1. Update the daemon

`isdone` needs a `comenqd` from this release. Restart the daemon after
installing it. Queued comments and posting history carry over unchanged.

## 2. Poll with `isdone`

`comenq isdone <id>` prints one line and exits with status 0 when the request
was posted or removed, 1 while it is queued or its removal is pending, and 2
when the answer cannot be determined. Repeat only while the status is 1:

```bash
while comenq isdone 1a2b3c4d; status=$?; [ "$status" -eq 1 ]; do sleep 30; done
(exit "$status")
```

Requests removed before the upgrade are reported as removed if the daemon still
holds their deletion markers, subject to the retention described in the
[users' guide](users-guide.md#unknown-identifiers).

Posting attempts that failed before the upgrade are not recorded either, so a
request queued then and removed afterwards reads as `removed` even if one of
those attempts might have created the comment. An attempt still open when the
new daemon starts is recorded.

## What does not need to change

Existing commands keep their output, exit statuses and wire format, and a new
daemon serves older clients. The daemon now numbers its deletion markers and
records in them the removal time and any posting attempt open or in doubt; a
daemon from the previous release still reads them. Markers such a daemon writes
after a rollback have no number, so after upgrading again they count as older
than every numbered one and may be pruned sooner.

Library consumers: `comenq_lib::protocol` gains `Request::Status`,
`RequestState` and a `status` field on `Response::Ok`, so exhaustive matches on
those types need an arm or a `..` pattern.

## Migration checklist

- [ ] Update and restart `comenqd`.
- [ ] Change polling scripts to repeat only on status 1.

## Common errors and fixes

`comenqd is too old for isdone; update the daemon to match this client`

: Install the matching `comenqd` and restart it.

`unknown identifier: never queued, or completed too long ago for the daemon to tell`

: Check the identifier against the one `put` printed.
