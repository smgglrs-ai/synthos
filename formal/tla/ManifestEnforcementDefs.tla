---- MODULE ManifestEnforcementDefs ----
\* Definitions for ManifestEnforcement model checking.
\* Provides the ManifestTargets operator override.

EXTENDS ManifestEnforcement

\* p1 is privileged — can send anywhere (bypassed by Privileged check)
\* p2 can send to p3 only
\* p3 can send to nobody (empty manifest)
MT(p) == CASE p = p1 -> {p2, p3}
           [] p = p2 -> {p3}
           [] p = p3 -> {}

====
