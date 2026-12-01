---
id: TASK-43
title: Demo video and README rewrite modelled on scree
status: Done
assignee:
  - '@claude'
created_date: '2026-12-01T17:15:02Z'
updated_date: '2026-12-01T18:23:54Z'
labels: []
dependencies: []
ordinal: 43000
---

## Description

<!-- SECTION:DESCRIPTION:BEGIN -->
The README should read like the one in the sibling scree repository, and cairn should have a silent walkthrough video in the same visual style covering Claude Code, the CLI, the web review UI and Herdr, so a new user sees the review loop before installing.
<!-- SECTION:DESCRIPTION:END -->

## Acceptance Criteria
<!-- AC:BEGIN -->
- [x] #1 README follows the structure and tone of the scree README and its commands match the current binary
- [x] #2 demo/ rebuilds the video from the real binary against throwaway data with a documented command
- [x] #3 The rendered video covers agent, CLI, web review and Herdr usage in the scree signature style
<!-- AC:END -->

## Implementation Plan

<!-- SECTION:PLAN:BEGIN -->
Carry over the scree demo pipeline and signature style into demo/; add browser screenshot scenes; rewrite README on the scree structure.
<!-- SECTION:PLAN:END -->

## Final Summary

<!-- SECTION:FINAL_SUMMARY:BEGIN -->
README rewritten on the scree structure. demo/ records Claude Code, web UI, CLI and Herdr and renders demo/video/exports/cairn-demo.mp4 (127.6 s, silent). Verified by rendering the video and inspecting frames; nix flake check passed on aarch64-darwin.
<!-- SECTION:FINAL_SUMMARY:END -->
