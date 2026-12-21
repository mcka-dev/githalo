# GitHalo Privacy Policy 

Effective date: 2026-12-11

## English

### 1. Local processing

GitHalo is an open-source desktop Git client and does not require a GitHalo account. It processes repository paths, file contents, commit history, and author names and email addresses contained in commits on your device to provide repository management and Git functionality. This information is not automatically uploaded to the project maintainers as telemetry or analytics.

### 2. Local storage

GitHalo stores repository registrations, groups, recent repository references, preferences, and synchronization state locally. On Windows, the default application data directory is `%LOCALAPPDATA%\githalo`. Repositories, commits, and Shelf patches remain in their respective local repository locations. Downloaded updates are stored in a local cache. The Windows installer also creates local installation logs.

Searches you explicitly add to Filters are saved per file in local preferences, including the search text, options, colors and enabled state. Removing a filter removes its saved entry. Large result indexes use temporary storage for line numbers and offsets.

If you configure a custom proxy, its address, bypass rules, and repository-specific settings are saved in the local preferences file. Any username or password included in a proxy URL is saved with that URL; the preferences file is not encrypted. These settings are not uploaded to the project maintainers.

### 3. Network connections

On Windows, automatic checks also query the public Git for Windows release on GitHub. Version comparison happens locally. Confirming **Update** downloads the official Git for Windows installer from GitHub and verifies it before launching Setup.

Gravatar is off by default. If you enable author photos in **Preferences → Workspace & Layout**, GitHalo sends Gravatar a SHA-256 hash of each displayed author's trimmed, lowercase email address over HTTPS. The hash can be matched to a known email address. Gravatar also receives the requesting IP address. GitHalo caches photos in memory only. Disabling the option stops new requests and clears the cache.

Automatic update checks are enabled by default and contact the GitHub API. The request User-Agent includes the GitHalo version. Update downloads contact GitHub and its download infrastructure. These services receive information necessary for network requests, such as the source IP address and request information. Update requests do not include repository files, commit contents, or your local repository list. Automatic update checks can be disabled in settings.

Clone, fetch, pull, and push operations use your local Git installation to communicate with remote services you configure. By default, GitHalo automatically fetches the currently selected repository approximately every ten minutes; this can be changed or disabled in settings. Remote services receive the authentication and Git protocol data required for these operations, including commits and file contents when pushed.

Connections may use system, Git, or application proxy settings. A configured proxy receives connection information and any proxy authentication required by your configuration. When you request a connectivity test, GitHalo may connect to the configured proxy or query an HTTP/HTTPS Git remote using Git. Your Git configuration, hooks, credential helpers, and other external tools may perform additional processing or network requests. Third-party services handle information under their own privacy policies.

### 4. Credentials and analytics

GitHalo relies on your local Git authentication configuration, including SSH agents and credential helpers. It does not maintain a separate store of Git hosting account passwords or tokens. Custom proxy credentials are handled as described above. The current version includes no usage analytics, advertising trackers, or automatic crash-report uploads.

### 5. Voluntary feedback

If you submit feedback through GitHub Issues or similar channels, maintainers receive the information you provide and your public account information. Public submissions may be visible to others. Remove credentials, tokens, private code, and other sensitive information before sharing logs, screenshots, or examples.

### 6. Control and contact

You can disable automatic update checks and automatic fetching, change or remove proxy settings, and remove repository registrations without deleting the repositories themselves. Uninstalling the Windows installer edition preserves application settings and repository data. Local settings remain until you change or remove them; cached updates may be replaced or cleaned up by the application. You may remove local application data after closing GitHalo. Removing application data does not remove repository contents or data already held by third-party services.

For privacy questions, contact the maintainers through the [project's GitHub Issues](https://github.com/chobitsX/githalo/issues) without posting sensitive information publicly. This policy will be updated when data-handling practices change.
