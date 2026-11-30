# Security

Report vulnerabilities privately through GitHub's "Report a vulnerability" button on the repository's Security tab,
or by email to ilja@release.art. Please don't open a public issue for them.

`proof-pdf` parses untrusted PDFs with its own Rust parser and, when asked, Ghostscript and veraPDF. Run it on files from outside your control
inside a container or with the usual sandboxing.
