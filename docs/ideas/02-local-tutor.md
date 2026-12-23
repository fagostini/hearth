# 02 — Parent-governed local tutor (idea)

**Rank:** #2. **Stack:** Ollama/llama.cpp behind Hearth Linux agent + Flutter. **Home:** later Hearth milestone (after 01).

## Gap
ChatGPT for Teens rated "Unacceptable Risk" by Common Sense (Oct 2026) — study mode bypassed by deleting a prefix. Khanmigo parent plans US-only. FOSS tutors (Yuanyuan Math, DeepTutor, Open WebUI with locked prompt) are hobby-grade, no mobile app.

## Idea
- Deterministic engine checks answers; local LLM only explains (Socratic, no answer dumping).
- Parent sets the topics and level it may cover.
- Hearth agent guards the model endpoint (kid can't bypass rules), stores transcripts for parent review, ntfy alert on flagged topics.
- Later: voice conversation mode with mistake memory.

## Risks / open
- EU AI Act: no grading, level placement, proctoring or profiling → stays outside Annex III high-risk (deadline 2 Dec 2027 — verify on EUR-Lex).
- Small models make math errors; family hardware bar.
