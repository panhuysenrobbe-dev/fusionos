# Upload Makefile to main (browser only)

Read first: the Makefile in this folder is the workspace snapshot. The raw URLs
for `fusionos/fusionos` returned 404, so the real `main` Makefile could not be
fetched. Open the repository's `Makefile` on the `main` branch and compare it
with this file before committing; if `main` already contains a line that holds
both `<script>` and `const B64 = "`, that line — not this snapshot — is the one
that needs the fix.

1. Open the repository on GitHub, switch the branch selector to `main`, open `Makefile`, and click the pencil icon (Edit this file).
2. Select the whole editor content and delete it.
3. Paste the complete contents of `ready-to-upload/Makefile`.
4. Scroll to "Commit changes", select "Commit directly to the `main` branch", and write a short message.
5. Click "Commit changes".
6. Open the Actions tab and confirm a new `boot-tests` run starts for that commit.