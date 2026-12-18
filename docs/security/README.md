# Security watch reports

The `security-watch` agent (`.claude/agents/security-watch.md`, ADR-0074)
runs twice a week. It reads public vulnerability sources, maps what it finds
to FoddiOS components and audits FoddiOS's own code for the same bug classes.

- `reports/YYYY-MM-DD.md` holds the public part of each run.
- Unfixed critical and high findings are never described here: they go to a
  private GitHub security advisory and are listed here only as "reported
  privately" until the fix is released.

To report a vulnerability yourself, see [SECURITY.md](../../SECURITY.md).

Reports describe public advisories in our own words and link to them.
Sources include the GitHub Advisory Database (CC-BY 4.0) and OSV (licence
per source). This product uses the NVD API but is not endorsed or certified
by the NVD.
