# Git bundle hand-offs

Use a Git bundle to carry committed work between enrolled Fleet peers. The
producer writes a bundle and its SHA-256 sidecar. The receiver applies its
own repository policy and records the verdict in its Fleet audit chain.
The owner controls publication.

## Produce and transfer

On each host, use an owner-controlled checkout with a local `.git` directory
or a bare repository. Use a separate transfer directory owned by the Fleet
user with mode 0700. Keep transferred files at mode 0600.

Run the following on the producer. Set `BASE_COMMIT` to the full object ID of
the base the receiver expects and substitute the local repository and transfer
paths. The bundle includes one branch and must contain new commits.

```sh
fleet handoff bundle create --peer desk --repo /srv/git/example \
  --base "$BASE_COMMIT" --branch refs/heads/work \
  --out /srv/handoff/change.bundle
```

Copy `change.bundle` and `change.bundle.sha256` through your approved file
transfer route. Keep the filename so the receiver can match it with the sidecar.
The producer's audit entry records the peer and digest.

## Verify on the receiving host

The receiving owner chooses the expected base, branch, author, date window,
size limits and frozen paths. Use the local repository containing the expected
base and select the producer's enrolled peer label.

```sh
fleet handoff bundle verify --peer build --repo /srv/git/example \
  --base "$BASE_COMMIT" --branch refs/heads/work --author dev@example.org \
  --date-min 2026-12-01T00:00:00Z --date-max 2026-12-31T23:59:59Z \
  --max-bytes 10485760 --max-lines 8000 --frozen 'LICENSE' \
  --frozen 'schema/**' /srv/handoff/change.bundle
```

Fleet copies the input into private scratch space while checking the SHA-256
sidecar. Git checks the bundle and its prerequisites using the local base
objects read-only, then imports the advertised branch into a disposable bare
repository. Fleet checks that the head is a new descendant of the expected
base and that every introduced commit has the exact author and committer
email and dates within the inclusive window.

The hard bundle limit is 50 MiB. Use `--max-bytes` for a lower transfer
ceiling. Fleet checks this policy ceiling and the tip's total text line count
after checking commits. Binary blobs count as zero, an unterminated final line
counts, and blobs above 2 MiB fail the size check. Frozen rules apply to each
introduced commit, including changes reverted later. Use `*` and `?` within
path components and `**` for recursive patterns.

A successful command prints `verified, ready for the owner to push` with the
head and bundle digest. Fetch remote-tracking refs first. Compare the bundle
and head with the printed values before preparing a push. The hash checks the
copied bytes and Git's author fields are self-reported. Inspect the changes
before publishing. Bundle verification records a verdict independently of
the scoped hand-off grants.

Failures return nonzero with a reason such as `digest-mismatch`,
`bundle-verify`, `wrong-base`, `wrong-author`, `date-outside-window`,
`size-limit` or `frozen-path`. The receiver audits the decision. Its audit entry
includes the producer label and either the verified digest or the rejection
reason.

## Host health

A local health collector may supply `push_block_lines` in the private
`$FLEET_HOME/health.json` sample. Supply a nonnegative count of the push-block
configuration lines observed by the collector. Fleet includes the count in
the signed host status while the sample is current.
