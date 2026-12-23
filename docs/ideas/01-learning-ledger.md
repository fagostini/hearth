# 01 — Hearth learning ledger + homework drill (idea)

**Rank:** #1. **Stack:** Hearth (Flutter app, Linux agent, ntfy) + alert core + fsrs-rs. **Home:** module set inside Hearth, not a new app.

## Gap
Nothing on the home side records whether learning happened. Family Link's "always allowed" view reports minutes only; school-run guardian portals show open counts at best. GCompris is alive but has no adaptive mastery and no parent view. FOSS homework trackers (homework-manager, school-tracker, tutortrack) are manual entry. Learning apps give their biggest gains on constrained skills such as spelling and times tables (+0.2–0.3 SD), which is exactly what a parent can drill at home. 96% of school apps send student data to third parties (ISL), so a self-hosted option has a privacy reason to exist.

## Idea
- **Homework drill:** parent pastes or photographs spelling words, vocabulary or a times table → offline FSRS drill, mastery grid.
- **Homework tasks:** each item the parent enters becomes a kid task with done / photo confirmation. Reading log (minutes, book list).
- **Learning ledger:** a "learning minutes" budget kept separate from free screen time; earn-to-unlock game minutes; weekly mastery digest ("stuck on 7×8").
- Open practice-event JSON so GCompris/KTouch can report.

## Milestones
Kid task view → reading log → drill → budget + earn-to-unlock → weekly digest → event schema.

## Risks / open
- Homework entry is manual (no school-platform feed); demand for that is unverified.
- Self-host per family = GDPR household exemption; hosted multi-family = data controller for children's data.
