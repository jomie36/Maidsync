# AGENTS.md — AI Assistant Guide for Maidsync

This file gives AI coding assistants (and human contributors) the mandatory rules and context for working on **Maidsync**.

## 1. Project Overview

**Maidsync** is a collaborative co-op tool maintained by multiple contributors (and their AI assistants).

*Update this section and Section 4 once the project scope, target platform, and tech stack are decided.*

## 2. Co-op Git & Pull Request Rules (Mandatory)

- **Never push directly to `main`.** Always work on a dedicated branch (`feat/<name>`, `fix/<name>`, or `chore/<name>`) and open a **Pull Request** on GitHub.
- **Never force-push shared branches** (`main` or another contributor's active branch).
- **Sync before starting work:** Fetch `origin` and base new branches on the latest `origin/main` to avoid merge conflicts.
- **Never merge PRs without explicit human approval.** Opening a PR is the end of the AI workflow unless a maintainer explicitly asks to merge.
- **Keep PRs small, focused, and reviewable.** Include a clear summary and verification steps in every PR description.

## 3. No Mock Data & Security Rules (Mandatory)

- **Never commit mock data, demo/placeholder content, fake users, fake telemetry/stats, or placeholder stubs (`TODO: mock`).** Use real state and clean empty states in committed code.
- **Never commit secrets, tokens, API keys, passwords, local `.env` files, or large binaries.**
- **Never delete or overwrite existing user data, databases, or unrelated collaborator work** without explicit approval.
- **Ask before making major changes:** Confirm with the maintainers before adding major dependencies, switching frameworks, or altering the project architecture.
- **Prefer the smallest complete change** that fully solves the task—avoid unnecessary abstractions, boilerplate, or unrequested features.

## 4. Verification & Conventions

- Run all relevant build, lint, typecheck, and test commands before committing or opening a PR. *(Add exact project commands here once the stack is set up.)*
- Write code, identifiers, comments, and commit messages in **English**.
- Reply to contributors in whatever language they use (e.g., German or English).
