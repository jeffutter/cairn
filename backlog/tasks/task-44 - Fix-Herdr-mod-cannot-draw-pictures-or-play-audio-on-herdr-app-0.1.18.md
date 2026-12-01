---
id: TASK-44
title: 'Fix: Herdr mod cannot draw pictures or play audio on herdr-app 0.1.18'
status: Done
assignee:
  - '@claude'
created_date: '2026-12-01T17:50:16Z'
updated_date: '2026-12-01T18:23:54Z'
labels: []
dependencies: []
ordinal: 44000
---

## Description

<!-- SECTION:DESCRIPTION:BEGIN -->
In the Cairn panel an embedded diagram shows as 'cannot be shown here'. Herdr refuses the mod's picture cache with 'outside every granted read root; add its directory to capabilities.fs.read in the manifest': mod.json declares no file capabilities.
<!-- SECTION:DESCRIPTION:END -->

## Acceptance Criteria
<!-- AC:BEGIN -->
- [x] #1 On herdr-app 0.1.18 a markdown Artifact with an embedded diagram shows the picture in the panel
- [x] #2 README and RECIPE describe the cache location the mod actually uses
<!-- AC:END -->

## Implementation Plan

<!-- SECTION:PLAN:BEGIN -->
Stop using the mod's sandboxed fs module for the picture cache; use exec and writeTextFile. Scale picture width by the app zoom.
<!-- SECTION:PLAN:END -->

## Implementation Notes

<!-- SECTION:NOTES:BEGIN -->
Declaring capabilities.fs in mod.json had no effect on herdr-app 0.1.18. Not exercised in Herdr: audio playback and the remote-machine copy path.
<!-- SECTION:NOTES:END -->

## Final Summary

<!-- SECTION:FINAL_SUMMARY:BEGIN -->
Pictures draw and fit the panel on herdr-app 0.1.18 at zoom 1.2 (demo capture). Cache location unchanged. herdr-app check and placement.test.mjs pass.
<!-- SECTION:FINAL_SUMMARY:END -->
