# Making a release

1. Raise `version` in `Cargo.toml`, build once so `Cargo.lock` follows, and commit both.
2. Tag that commit and push the tag: `git tag v0.9.4`, then `git push origin v0.9.4`.
3. GitHub Actions builds `Notch.exe` and drafts a release. Once signing is set up, approve the request in SignPath when it asks; the build waits up to 100 minutes.
4. Write what is new in the draft, try the file, and publish it. Only then do running copies of Notch find it.

Don't replace `Notch.exe` in a draft with one built elsewhere: it would lose its signature and its proof of origin.

Anyone can check that a file was built here:

```bash
gh attestation verify Notch.exe --repo jughead-z/kuppo-notch
```

# Setting up signing

Until this is done, releases are built the same way, without a signature.

1. Turn on two-factor sign-in on GitHub. SignPath Foundation requires it, there and on SignPath.
2. Read the [conditions](https://signpath.org/terms.html) and apply at [signpath.org](https://signpath.org). They want a project with some reputation, so a very new one may have to wait.
3. Once accepted, connect this repository in SignPath with GitHub as its trusted build system, and use this artifact configuration:

   ```xml
   <artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
     <parameters>
       <parameter name="version" required="true" />
     </parameters>
     <zip-file>
       <pe-file path="Notch.exe" product-name="Kuppo Notch" product-version="${version}">
         <authenticode-sign />
       </pe-file>
     </zip-file>
   </artifact-configuration>
   ```

4. In this repository, under **Settings > Secrets and variables > Actions**, add:

   | Kind | Name | Value |
   |---|---|---|
   | Secret | `SIGNPATH_API_TOKEN` | a SignPath token that may submit requests |
   | Variable | `SIGNPATH_ORGANIZATION_ID` | the organization's ID; signing is on once this is set |
   | Variable | `SIGNPATH_PROJECT_SLUG` | the project's slug |
   | Variable | `SIGNPATH_POLICY_SLUG` | the slug of the release signing policy |

5. After the first signed release, update **Download** and **Code signing policy** in the README, which say that the file isn't signed.
