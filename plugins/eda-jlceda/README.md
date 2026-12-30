# JLCEDA / EasyEDA Pro (`nexteda.eda-jlceda`)

Reads, checks, edits and exports boards with the JLCEDA Pro on your computer, through its official command line (`lceda-pro`). The plugin is WebAssembly: a call sees a copy of the work copy it names and its run directory, nothing else, and the host runs the command line for it.

## What an edit is

- The plugin never writes project files by hand. Reviewed scripts (`templates/v1`) ask the editor to, in a hidden session of its own.
- After an edit the project is closed, opened again and read back. Only when it reads exactly as asked for does the host put the changes into the work copy. After any error it keeps nothing.
- Your project changes only when you approve the change of the work copy into it.

## Which versions

JLCEDA Pro 4.1.123 is the reviewed one, and what 4.1.148 changed since has been reviewed as well. A newer 4.x is compared with them once, method by method; tools that use a method changed in any other way are switched off and say so. `jlceda_self_test` tries out what works. 4.1.148 opens a project only while you are signed in to it: sign in and leave it open.

The client has to be in half-offline mode. If it is installed somewhere NextEDA does not look, you are asked for its place once.

The page 嘉立创EDA (`status.html`) says whether the editor on this computer can be used, and what to do when it cannot.
