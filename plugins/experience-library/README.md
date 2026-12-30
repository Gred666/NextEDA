# NextEDA Local Experience Library Plugin (`nexteda.experience`)

Standard Layer-2 MCP process plugin providing the local hardware engineering experience library
(`experience_query`, `experience_write`): verified component records, user preferences, FTS5 +
physical-value-normalized retrieval, export backup, and redacted experience-pack publishing.

- Persistent storage: host-managed `<data_dir>/plugin-data/nexteda_experience/` (`permissions.data = "plugin-data"`, `permissions.network = "none"`).
- Human confirmation: host-mediated elicitation (`permissions.confirm = true`).
- Legacy migration: on first run, safely backs up and migrates an existing `<data_dir>/experience/experience.db` with full integrity and row-count verification.
