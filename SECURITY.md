# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub: open the repository's **Security** tab
and choose **Report a vulnerability**. Do not open a public issue for a security problem.

Include what you found, how to reproduce it and what an attacker could do with it. You will get
an answer as soon as possible; fixes are released as a new version with the advisory.

## Scope

Acervo works offline on the user's own files. Reports are especially welcome about:

- anything that could delete, overwrite or corrupt a user's photos or videos;
- crafted photo, video or metadata files (EXIF, XMP, HEIF, MP4, RAW) that crash the app or read
  memory out of bounds;
- ways for content to reach code execution through the app's webview or its commands.

## Verifying a download

Every release lists the SHA-256 of its installer and carries a GitHub build provenance
attestation:

```
gh attestation verify Acervo_<version>_x64-setup.exe --repo jj-p-p/acervo
```
