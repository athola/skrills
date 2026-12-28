//! Browser integration tests for the web dashboard.
//!
//! Uses chromiumoxide to launch a headless Chrome instance and test
//! the full browser experience: HTML rendering, JavaScript execution,
//! CSS layout, and user interactions.

#![cfg(feature = "http-transport")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::Page;
use futures::StreamExt;
use serial_test::serial;

/// Returns true if a Chrome/Chromium binary is available on the system.
fn chrome_available() -> bool {
    use std::process::Command;
    // Try common Chrome binary names
    for bin in &[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
    ] {
        if Command::new(bin)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return true;
        }
    }
    // Also check CHROME_PATH env var
    if let Ok(path) = std::env::var("CHROME_PATH") {
        return std::path::Path::new(&path).exists();
    }
    false
}

/// Skip the test at runtime if Chrome is not installed, except under CI:
/// there a missing Chrome would make the whole suite pass while testing
/// nothing, so it fails instead.
macro_rules! skip_without_chrome {
    () => {
        if !chrome_available() {
            if std::env::var_os("CI").is_some_and(|v| !v.is_empty()) {
                panic!("Chrome is required under CI (CI is set); install it or set CHROME_PATH");
            }
            eprintln!("Skipping: Chrome not found on this system");
            return;
        }
    };
}

/// Poll the page until `js_expr` (a JS expression returning a boolean) evaluates to `true`.
/// Returns `Ok(())` on success, or an error message on timeout.
async fn wait_for_element(page: &Page, selector: &str, timeout: Duration) -> anyhow::Result<()> {
    let js = format!("document.querySelector('{}') !== null", selector);
    let start = Instant::now();
    loop {
        let found: bool = page
            .evaluate(js.as_str())
            .await
            .map(|v| v.into_value().unwrap_or(false))
            .unwrap_or(false);
        if found {
            return Ok(());
        }
        if start.elapsed() > timeout {
            anyhow::bail!("Timeout waiting for element: {}", selector);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Poll the page until `js_expr` evaluates to `true`.
/// Use this for conditions more complex than simple element existence.
async fn wait_for_condition(
    page: &Page,
    js_expr: &str,
    description: &str,
    timeout: Duration,
) -> anyhow::Result<()> {
    let start = Instant::now();
    loop {
        let met: bool = page
            .evaluate(js_expr)
            .await
            .map(|v| v.into_value().unwrap_or(false))
            .unwrap_or(false);
        if met {
            return Ok(());
        }
        if start.elapsed() > timeout {
            anyhow::bail!("Timeout waiting for condition: {}", description);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Create a test skill directory with sample SKILL.md files.
fn create_test_skills(dir: &std::path::Path) {
    for name in &["alpha-skill", "beta-skill", "gamma-skill"] {
        let skill_dir = dir.join(name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!(
                "---\nname: {}\ndescription: A test skill called {}\n---\n\n# {}\n\nTest content for {}.",
                name, name, name, name
            ),
        )
        .unwrap();
    }
}

/// Points HOME at one temp dir for this whole test binary before any server
/// starts, so the metrics store the server opens (`~/.skrills/metrics.db`)
/// is not the developer's. Set once and never changed afterwards.
fn isolate_home() {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().expect("temp HOME");
        std::env::set_var("HOME", dir.path());
        dir
    });
}

/// Start the HTTP server in the background and return the base URL.
async fn start_test_server(skill_dirs: Vec<PathBuf>) -> (String, tokio::task::JoinHandle<()>) {
    isolate_home();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("should bind to ephemeral port");
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    drop(listener);

    let bind = format!("127.0.0.1:{}", port);
    let base_url = format!("http://127.0.0.1:{}", port);

    let skill_dirs_for_api = skill_dirs.clone();
    let handle = tokio::spawn(async move {
        let dirs = skill_dirs.clone();
        let _ = skrills_server::http_transport::serve_http_with_security(
            move || {
                skrills_server::app::SkillService::new_with_ttl(
                    dirs.clone(),
                    Duration::from_secs(60),
                )
                .map_err(std::io::Error::other)
            },
            &bind,
            skrills_server::http_transport::HttpSecurityConfig::default(),
            skill_dirs_for_api,
            false,
        )
        .await;
    });

    // Poll until the server is accepting connections (up to 10s)
    let client = reqwest::Client::new();
    let start = Instant::now();
    let server_timeout = Duration::from_secs(10);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if client.get(&base_url).send().await.is_ok() {
            break;
        }
        if start.elapsed() > server_timeout {
            panic!(
                "Timeout: test server at {} did not become ready within {:?}",
                base_url, server_timeout
            );
        }
    }

    (base_url, handle)
}

/// Launch a headless Chrome browser and return the browser and handler task.
async fn launch_browser() -> (Browser, tokio::task::JoinHandle<()>) {
    // Browsers sharing the default profile refuse to start side by side.
    let profile = tempfile::tempdir().expect("browser profile");
    let config = BrowserConfig::builder()
        .user_data_dir(profile.path())
        .no_sandbox()
        .arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--disable-dev-shm-usage")
        .build()
        .expect("Failed to build browser config");

    let (browser, mut handler) = Browser::launch(config)
        .await
        .expect("Failed to launch Chrome; is Google Chrome installed?");

    let handle = tokio::spawn(async move {
        let _profile = profile;
        while handler.next().await.is_some() {}
    });

    (browser, handle)
}

// ── Dashboard Loading Tests ──

#[tokio::test]
#[serial]
async fn browser_loads_dashboard_page() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_element(&page, "header h1", Duration::from_secs(5))
        .await
        .expect("header h1 should appear after page load");

    // Check page title
    let title = page.get_title().await.unwrap().unwrap_or_default();
    assert_eq!(
        title, "Skrills Dashboard",
        "Page title should be 'Skrills Dashboard'"
    );

    // Check header exists
    let header_text: String = page
        .evaluate("document.querySelector('header h1')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(header_text, "Skrills");

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_renders_panels() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_element(&page, ".skills-panel", Duration::from_secs(5))
        .await
        .expect("skills-panel should appear after page load");

    let skills_panel: bool = page
        .evaluate("document.querySelector('.skills-panel') !== null")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(skills_panel, "Skills panel should exist");

    let activity_panel: bool = page
        .evaluate("document.querySelector('.activity-panel') !== null")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(activity_panel, "Activity panel should exist");

    let loads_panel: bool = page
        .evaluate("document.querySelector('.loads-panel') !== null")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(loads_panel, "Loads panel should exist");

    server_handle.abort();
    browser_handle.abort();
}

// ── JavaScript Data Fetching Tests ──

#[tokio::test]
#[serial]
async fn browser_fetches_and_renders_skills() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    // Wait for JS to fetch skills and render them into the DOM
    wait_for_condition(
        &page,
        "document.querySelectorAll('.skill-item').length === 3",
        "3 skill items to be rendered",
        Duration::from_secs(5),
    )
    .await
    .expect("skill items should be rendered after data fetch");

    // Check skill count in header
    let skill_count: String = page
        .evaluate("document.getElementById('skill-count')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(skill_count, "3", "Skill count should be 3");

    // Check skill items rendered in the list
    let skill_items_count: i64 = page
        .evaluate("document.querySelectorAll('.skill-item').length")
        .await
        .unwrap()
        .into_value()
        .unwrap_or(0);
    assert_eq!(skill_items_count, 3, "Should render 3 skill items");

    // Verify skill names are present
    let skill_names: Vec<String> = page
        .evaluate("Array.from(document.querySelectorAll('.skill-name')).map(el => el.textContent)")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();

    // Skill names from discovery include path suffix (e.g. "alpha-skill/SKILL.md")
    assert!(
        skill_names.iter().any(|n| n.contains("alpha-skill")),
        "Should contain alpha-skill, got: {:?}",
        skill_names
    );
    assert!(
        skill_names.iter().any(|n| n.contains("beta-skill")),
        "Should contain beta-skill, got: {:?}",
        skill_names
    );
    assert!(
        skill_names.iter().any(|n| n.contains("gamma-skill")),
        "Should contain gamma-skill, got: {:?}",
        skill_names
    );

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_updates_last_update_timestamp() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    // Wait until the last-update element is populated (changes from initial '-')
    wait_for_condition(
        &page,
        "(document.getElementById('last-update')?.textContent || '-') !== '-'",
        "last-update timestamp to be populated",
        Duration::from_secs(5),
    )
    .await
    .expect("last-update element should be updated after data fetch");

    let last_update: String = page
        .evaluate("document.getElementById('last-update')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();

    assert_ne!(
        last_update, "-",
        "Last update should be updated from initial '-'"
    );
    assert!(!last_update.is_empty(), "Last update should not be empty");

    server_handle.abort();
    browser_handle.abort();
}

// ── Skill Selection / Click Interaction Tests ──

#[tokio::test]
#[serial]
async fn browser_click_skill_shows_details() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_element(&page, ".skill-item", Duration::from_secs(5))
        .await
        .expect("at least one skill item should appear before clicking");

    // Open the second skill, then the first: details follow the last one opened.
    for index in [1, 0] {
        page.evaluate(format!(
            "document.querySelectorAll('.skill-item button')[{index}].click()"
        ))
        .await
        .unwrap();
    }
    let open: Vec<String> = page
        .evaluate(
            "Array.from(document.querySelectorAll('.skill-details')).map(d => d.parentElement.textContent)",
        )
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert_eq!(open.len(), 1, "one skill is open at a time: {open:?}");
    assert!(
        open[0].contains("A test skill called alpha-skill") && open[0].contains("Path"),
        "details should open under the clicked skill, got: {open:?}"
    );

    // Clicking it again closes it.
    page.evaluate("document.querySelector('.skill-item button').click()")
        .await
        .unwrap();
    let still_open: bool = page
        .evaluate("document.querySelector('.skill-details') !== null")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(!still_open, "a second click should close the details");

    server_handle.abort();
    browser_handle.abort();
}

// ── CSS Layout Tests ──

#[tokio::test]
#[serial]
async fn browser_css_loaded_and_applied() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    // Wait until CSS is loaded: body background should not be transparent
    wait_for_condition(
        &page,
        "getComputedStyle(document.body).backgroundColor !== 'rgba(0, 0, 0, 0)'",
        "CSS to load and apply background color",
        Duration::from_secs(5),
    )
    .await
    .expect("CSS should be loaded and applied");

    // Verify CSS is loaded by checking computed styles
    let bg_color: String = page
        .evaluate("getComputedStyle(document.body).backgroundColor")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();

    assert!(
        !bg_color.is_empty() && bg_color != "rgba(0, 0, 0, 0)",
        "Body should have a non-transparent background color (CSS loaded). Got: {}",
        bg_color
    );

    // Check grid layout on main element
    let main_display: String = page
        .evaluate("getComputedStyle(document.querySelector('main')).display")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();

    assert_eq!(main_display, "grid", "Main element should use grid layout");

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_panels_have_correct_layout() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_condition(
        &page,
        "document.querySelectorAll('.panel:not([hidden])').length === 4",
        "4 panel elements to be present",
        Duration::from_secs(5),
    )
    .await
    .expect("all 4 panel elements should appear");

    // Check that all 4 panels are visible (loads, recent, MCP servers, installed skills)
    let panel_count: i64 = page
        .evaluate("document.querySelectorAll('.panel:not([hidden])').length")
        .await
        .unwrap()
        .into_value()
        .unwrap_or(0);
    assert_eq!(panel_count, 4, "Should have 4 panel elements");

    // Check panels have non-zero dimensions
    let panels_visible: bool = page
        .evaluate(
            "Array.from(document.querySelectorAll('.panel:not([hidden])')).every(p => p.offsetWidth > 0 && p.offsetHeight > 0)",
        )
        .await
        .unwrap()
        .into_value()
        .unwrap_or(false);
    assert!(panels_visible, "All panels should have non-zero dimensions");

    server_handle.abort();
    browser_handle.abort();
}

// ── Empty State Tests ──

#[tokio::test]
#[serial]
async fn browser_empty_skills_shows_no_skills_found() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    // Don't create any skills

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    // Wait for the empty state to render (skill-count shows "0")
    wait_for_condition(
        &page,
        "(document.getElementById('skill-count')?.textContent || '') === '0'",
        "skill count to show '0' for empty state",
        Duration::from_secs(5),
    )
    .await
    .expect("skill count should show 0 when no skills exist");

    let skill_count: String = page
        .evaluate("document.getElementById('skill-count')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(skill_count, "0", "Skill count should be 0");

    // Check for empty state message
    let empty_msg: String = page
        .evaluate("document.querySelector('.skill-list .empty')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(
        empty_msg, "No skills found",
        "Should show 'No skills found' when no skills exist"
    );

    server_handle.abort();
    browser_handle.abort();
}

// ── Header Stats Tests ──

#[tokio::test]
#[serial]
async fn browser_header_says_when_nothing_is_recorded() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_condition(
        &page,
        "document.getElementById('headline')?.textContent === 'No skill loads recorded yet'
            && document.querySelector('#loads-content .empty')?.textContent.startsWith('Use a skill')
            && document.getElementById('filters').hidden",
        "the header and ranking to say nothing is recorded, with nothing to filter",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    server_handle.abort();
    browser_handle.abort();
}

// ── Footer Tests ──

#[tokio::test]
#[serial]
async fn browser_footer_exists() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_element(&page, "footer", Duration::from_secs(5))
        .await
        .expect("footer element should appear after page load");

    let footer_exists: bool = page
        .evaluate("document.querySelector('footer') !== null")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(footer_exists, "Footer should exist");

    server_handle.abort();
    browser_handle.abort();
}

// ── Metrics Panel Default State ──

#[tokio::test]
#[serial]
async fn browser_filters_loads_by_harness() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    // Answer the loads request in the page, so no transcripts are needed.
    let page = browser.new_page("about:blank").await.unwrap();
    page.evaluate_on_new_document(
        r#"const realFetch = window.fetch;
        window.fetch = (url, options) => url !== '/api/metrics/loads' ? realFetch(url, options)
            : Promise.resolve(new Response(JSON.stringify({
                loads: 5, sessions: 3,
                by_harness: { claude: { loads: 3, sessions: 2 }, codex: { loads: 2, sessions: 1 } },
                skills: [
                    { skill_name: 'plug:one', loads: 4, sessions: 3, by_harness: {
                        claude: { loads: 3, sessions: 2 }, codex: { loads: 1, sessions: 1 } } },
                    { skill_name: 'two', loads: 1, sessions: 1, by_harness: {
                        codex: { loads: 1, sessions: 1 } } },
                ],
                recent: [
                    { id: 2, skill_name: 'plug:one', harness: 'claude', created_at: '2026-01-02T10:00:00Z' },
                    { id: 1, skill_name: 'two', harness: 'codex', created_at: '2026-01-01T10:00:00Z' },
                ],
            })));"#,
    )
    .await
    .unwrap();
    page.goto(&base_url).await.unwrap();

    let shows = |headline: &str, rows: &str, recent: &str| {
        format!(
            "document.getElementById('headline').textContent === '{headline}'
            && [...document.querySelectorAll('.loads tbody tr')]
                .map(r => [...r.children].map(c => c.textContent).join(' ')).join('|') === '{rows}'
            && [...document.querySelectorAll('.activity-name')]
                .map(n => n.textContent).join('|') === '{recent}'"
        )
    };
    let everything = shows(
        "5 skill loads in 3 sessions",
        "plug:one 4 3|two 1 1",
        "plug:one|two",
    );
    wait_for_condition(&page, &everything, "all loads", Duration::from_secs(5))
        .await
        .unwrap();

    page.evaluate("document.querySelectorAll('#filters button')[1].click()")
        .await
        .unwrap();
    let claude = shows("3 skill loads in 2 sessions", "plug:one 3 2", "plug:one");
    wait_for_condition(&page, &claude, "Claude loads", Duration::from_secs(5))
        .await
        .unwrap();

    server_handle.abort();
    browser_handle.abort();
}

// ── Skill Source Display Tests ──

#[tokio::test]
#[serial]
async fn browser_skill_items_show_source() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    wait_for_condition(
        &page,
        "document.querySelectorAll('.skill-source').length === 3",
        "3 skill-source elements to be rendered",
        Duration::from_secs(5),
    )
    .await
    .expect("all skill source elements should appear after data fetch");

    // Each skill item should have a source span
    let source_count: i64 = page
        .evaluate("document.querySelectorAll('.skill-source').length")
        .await
        .unwrap()
        .into_value()
        .unwrap_or(0);

    assert_eq!(
        source_count, 3,
        "Each skill item should have a source element"
    );

    server_handle.abort();
    browser_handle.abort();
}

// ── Sort Toggle Tests ──

#[tokio::test]
#[serial]
async fn browser_sort_button_toggles_order() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;

    let page = browser.new_page(&base_url).await.unwrap();
    // Wait for skills to load so the sort button is functional
    wait_for_element(&page, "#sort-btn", Duration::from_secs(5))
        .await
        .expect("sort button should appear");
    wait_for_condition(
        &page,
        "document.querySelectorAll('.skill-item').length === 3",
        "3 skill items to be rendered before sorting",
        Duration::from_secs(5),
    )
    .await
    .expect("skill items should be rendered before testing sort");

    // Default sort label
    let sort_text: String = page
        .evaluate("document.getElementById('sort-btn')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(
        sort_text, "Sort: Discovery",
        "Sort button should default to 'Sort: Discovery'"
    );

    // Click to toggle to alphabetical
    page.evaluate("document.getElementById('sort-btn')?.click()")
        .await
        .unwrap();
    wait_for_condition(
        &page,
        "(document.getElementById('sort-btn')?.textContent || '') === 'Sort: A-Z'",
        "sort button text to change to 'Sort: A-Z'",
        Duration::from_secs(5),
    )
    .await
    .expect("sort button should update after click");

    let sort_text: String = page
        .evaluate("document.getElementById('sort-btn')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(
        sort_text, "Sort: A-Z",
        "Sort button should change to 'Sort: A-Z' after click"
    );

    // Verify skills are in alphabetical order
    let skill_names: Vec<String> = page
        .evaluate("Array.from(document.querySelectorAll('.skill-name')).map(el => el.textContent)")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert!(
        skill_names.len() >= 2,
        "Should have at least 2 skills to verify order"
    );
    let mut sorted = skill_names.clone();
    sorted.sort();
    assert_eq!(
        skill_names, sorted,
        "Skills should be in alphabetical order after sort toggle"
    );

    // Click again to toggle back to discovery
    page.evaluate("document.getElementById('sort-btn')?.click()")
        .await
        .unwrap();
    wait_for_condition(
        &page,
        "(document.getElementById('sort-btn')?.textContent || '') === 'Sort: Discovery'",
        "sort button text to change back to 'Sort: Discovery'",
        Duration::from_secs(5),
    )
    .await
    .expect("sort button should toggle back after second click");

    let sort_text: String = page
        .evaluate("document.getElementById('sort-btn')?.textContent || ''")
        .await
        .unwrap()
        .into_value()
        .unwrap_or_default();
    assert_eq!(
        sort_text, "Sort: Discovery",
        "Sort button should toggle back to 'Sort: Discovery'"
    );

    server_handle.abort();
    browser_handle.abort();
}

// ── Long List and Narrow Screen Tests ──

#[tokio::test]
#[serial]
async fn browser_pages_and_sorts_more_skills_than_one_request_returns() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    // More than the 200 the API returns at once.
    for n in 0..230 {
        let dir = tmp.path().join(format!("skill-{n:03}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: skill-{n:03}\ndescription: d\n---\n"),
        )
        .unwrap();
    }

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = browser.new_page(&base_url).await.unwrap();

    for shown in [50, 100, 150, 200, 230] {
        wait_for_condition(
            &page,
            &format!("document.querySelectorAll('.skill-item').length === {shown}"),
            &format!("{shown} skills to be shown"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        page.evaluate("document.getElementById('skills-more').click()")
            .await
            .unwrap();
    }
    let done: bool = page
        .evaluate("document.getElementById('skills-more').hidden")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(done, "nothing is left to show");

    page.evaluate("document.getElementById('sort-btn').click()")
        .await
        .unwrap();
    wait_for_condition(
        &page,
        "document.getElementById('sort-btn').textContent === 'Sort: A-Z'
            && document.querySelector('.skill-name').textContent === 'skill-000'
            && [...document.querySelectorAll('.skill-name')].pop().textContent === 'skill-229'",
        "every skill to be sorted, not only the first request's",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    server_handle.abort();
    browser_handle.abort();
}

/// The page once said it refreshed while only the count changed.
#[tokio::test]
#[serial]
async fn browser_refresh_keeps_open_details_and_drops_removed_skills() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    // Run the timed refresh on demand, and hide skills past `keep`.
    page.evaluate_on_new_document(
        r#"window.setInterval = refresh => { window.refreshNow = refresh; };
        window.keep = 3;
        const realFetch = window.fetch;
        window.fetch = async (url, options) => {
            const res = await realFetch(url, options);
            if (!url.startsWith('/api/skills?')) return res;
            const data = await res.json();
            const items = data.items.slice(0, window.keep);
            return new Response(JSON.stringify({ ...data, items, total: items.length }));
        };"#,
    )
    .await
    .unwrap();
    page.goto(&base_url).await.unwrap();
    wait_for_condition(
        &page,
        "document.querySelectorAll('.skill-item').length === 3",
        "3 skills",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let after: (bool, bool, usize) = page
        .evaluate(
            "(async () => {
                document.querySelector('.skill-item button').click();
                const open = document.querySelector('.skill-details');
                await window.refreshNow();
                const untouched = open.isConnected;
                window.keep = 1;
                await window.refreshNow();
                return [untouched, document.querySelector('.skill-details') !== null,
                    document.querySelectorAll('.skill-item').length];
            })()",
        )
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert_eq!(
        after,
        (true, true, 1),
        "(details untouched by an unchanged refresh, still open after the list changed, skills left)"
    );

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_suggests_cleanup_and_says_why() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());
    std::fs::create_dir_all(tmp.path().join("notes")).unwrap();
    std::fs::write(tmp.path().join("notes/SKILL.md"), "# Only notes\n").unwrap();

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = browser.new_page(&base_url).await.unwrap();

    wait_for_condition(
        &page,
        "document.getElementById('cleanup-count').textContent === '1'
            && document.querySelectorAll('.cleanup-group').length === 1
            && document.querySelector('.cleanup-item') === null",
        "one closed suggestion, once the first import is done",
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    page.evaluate("document.querySelector('.cleanup-group button').click()")
        .await
        .unwrap();
    let group: String = page
        .evaluate("document.querySelector('.cleanup-group').textContent")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert!(
        group.contains("Agents choose a skill by its description")
            && group.contains("notes/SKILL.md"),
        "{group}"
    );

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_fits_a_narrow_screen() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());
    std::fs::create_dir_all(tmp.path().join("w".repeat(90))).unwrap();
    std::fs::write(
        tmp.path().join("w".repeat(90)).join("SKILL.md"),
        "---\nname: wide\ndescription: d\n---\n",
    )
    .unwrap();

    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = browser.new_page(&base_url).await.unwrap();
    page.execute(
        chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams::new(
            320, 640, 1.0, true,
        ),
    )
    .await
    .unwrap();
    wait_for_condition(
        &page,
        "document.querySelectorAll('.skill-item').length === 4",
        "4 skills",
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    page.evaluate("document.querySelectorAll('.skill-item button')[3].click()")
        .await
        .unwrap();

    let widths: (i64, i64) = page
        .evaluate("[document.documentElement.scrollWidth, document.documentElement.clientWidth]")
        .await
        .unwrap()
        .into_value()
        .unwrap();
    assert_eq!(widths, (320, 320), "the page should not scroll sideways");

    server_handle.abort();
    browser_handle.abort();
}

/// Opens the dashboard with `script` run before the page's own.
async fn open_with(browser: &Browser, base_url: &str, script: &str) -> Page {
    let page = browser.new_page("about:blank").await.unwrap();
    page.evaluate_on_new_document(script).await.unwrap();
    page.goto(base_url).await.unwrap();
    page
}

/// Answers `url` with `json` (a JS expression) and runs refreshes on demand.
fn stub(url: &str, json: &str) -> String {
    format!(
        "window.setInterval = refresh => {{ window.refreshNow = refresh; }};
        const realFetch = window.fetch;
        window.fetch = (url, options) => url !== '{url}' ? realFetch(url, options)
            : Promise.resolve(new Response(JSON.stringify({json})));"
    )
}

async fn eval<T: serde::de::DeserializeOwned>(page: &Page, js: &str) -> T {
    page.evaluate(js).await.unwrap().into_value().unwrap()
}

#[tokio::test]
#[serial]
async fn browser_refresh_leaves_the_scroll_position_and_the_focus_alone() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let cleanup = "{ installed: 60, suggested: window.total, unused_days: 90, short_history: {},
        groups: [{ reason: 'unused', total: window.total, items: [...Array(60).keys()].map(n =>
            ({ name: 's' + n, path: '/s' + n, skills: 1, last_used: null, kept: null })) }] }";
    let script = format!("window.total = 60; {}", stub("/api/cleanup", cleanup));
    let page = open_with(&browser, &base_url, &script).await;
    wait_for_element(&page, ".cleanup-group button", Duration::from_secs(5))
        .await
        .unwrap();

    let (after_more, scrolled, after_refresh): (String, bool, String) = eval(
        &page,
        "(async () => {
            const last = () => [...document.querySelectorAll('.cleanup-group button')].pop();
            last().click();
            last().focus();
            last().click();
            const afterMore = document.activeElement.textContent;
            window.scrollTo(0, 0);
            const before = window.scrollY;
            window.total = 61;
            await window.refreshNow();
            return [afterMore, window.scrollY !== before, document.activeElement.textContent];
        })()",
    )
    .await;

    assert_eq!(after_more, "Show more", "focus after Show more");
    assert!(!scrolled, "a refresh scrolled the page");
    assert_eq!(after_refresh, "Show more", "focus after a refresh");

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_names_the_section_that_failed_and_keeps_the_rest() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    create_test_skills(tmp.path());
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = open_with(
        &browser,
        &base_url,
        "window.setInterval = refresh => { window.refreshNow = refresh; };
        const realFetch = window.fetch;
        window.fetch = (url, options) => window.down ? Promise.reject(new TypeError('no network'))
            : url !== '/api/cleanup' ? realFetch(url, options)
            : Promise.resolve(new Response('', { status: 500 }));",
    )
    .await;
    wait_for_condition(
        &page,
        "!document.getElementById('notice').hidden",
        "the notice",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let notice = "document.getElementById('notice').textContent";
    let one: String = eval(&page, notice).await;
    assert_eq!(
        one,
        "Could not read cleanup suggestions. The skrills log says why."
    );
    let skills: usize = eval(&page, "document.querySelectorAll('.skill-item').length").await;
    assert_eq!(skills, 3);

    let down: String = eval(
        &page,
        &format!(
            "(async () => {{ window.down = true; await window.refreshNow(); return {notice}; }})()"
        ),
    )
    .await;
    assert!(down.contains("still running"), "{down}");

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_shows_recent_loads_before_the_slowest_request_answers() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = open_with(
        &browser,
        &base_url,
        "const realFetch = window.fetch;
        const used = { loads: 1, sessions: 1, by_harness: {}, skills: [], recent: [
            { harness: 'claude', skill_name: 'quick', created_at: '2026-12-01 10:00:00' }] };
        window.fetch = (url, options) => url === '/api/cleanup' ? new Promise(() => {})
            : url === '/api/metrics/loads' ? Promise.resolve(new Response(JSON.stringify(used)))
            : realFetch(url, options);",
    )
    .await;

    wait_for_condition(
        &page,
        "document.getElementById('activity-list').textContent.includes('quick')",
        "Recent to be drawn while cleanup is pending",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_reads_nothing_while_the_tab_is_hidden() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let page = open_with(
        &browser,
        &base_url,
        "window.setInterval = refresh => { window.refreshNow = refresh; };
        window.requests = 0;
        const realFetch = window.fetch;
        window.fetch = (url, options) => { window.requests += 1; return realFetch(url, options); };
        Object.defineProperty(document, 'hidden', { get: () => window.away === true });",
    )
    .await;
    wait_for_condition(
        &page,
        "document.getElementById('last-update').textContent.includes(':')",
        "the first refresh",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let (hidden, shown): (usize, usize) = eval(
        &page,
        "(async () => {
            const start = window.requests;
            window.away = true;
            await window.refreshNow();
            const hidden = window.requests - start;
            window.away = false;
            document.dispatchEvent(new Event('visibilitychange'));
            return [hidden, window.requests - start];
        })()",
    )
    .await;
    assert_eq!(hidden, 0, "requests from a hidden tab");
    assert!(shown > 0, "showing the tab should catch up");

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_finds_loads_recorded_under_the_frontmatter_name() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(tmp.path().join("folder")).unwrap();
    std::fs::write(
        tmp.path().join("folder/SKILL.md"),
        "---\nname: own-name\ndescription: d\n---\n",
    )
    .unwrap();
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let used = "{ loads: 5, sessions: 2, recent: [], by_harness: { claude: { loads: 5, sessions: 2 } },
        skills: ['folder', 'own-name'].map((skill_name, n) => ({ skill_name, loads: 2 + n, sessions: 1,
            by_harness: { claude: { loads: 2 + n, sessions: 1 } } })) }";
    let page = open_with(&browser, &base_url, &stub("/api/metrics/loads", used)).await;

    wait_for_condition(
        &page,
        "document.querySelector('.skill-loads')?.textContent === '5 loads'",
        "loads under both names",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    server_handle.abort();
    browser_handle.abort();
}

#[tokio::test]
#[serial]
async fn browser_shows_windows_versions_and_reasons_it_does_not_know() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let cleanup = r"{ installed: 2, suggested: 2, unused_days: 90, short_history: {}, groups: [
        { reason: 'old_version', total: 1, items: [{ name: 'p 1.0.0', path: 'C:\\p\\1.0.0', skills: 1,
            last_used: null, kept: 'C:\\p\\2.0.0' }] },
        { reason: 'brand_new', total: 1, items: [{ name: 'x', path: '/x', skills: 1, last_used: null, kept: null }] }] }";
    let page = open_with(&browser, &base_url, &stub("/api/cleanup", cleanup)).await;
    wait_for_condition(
        &page,
        "document.querySelectorAll('.cleanup-group').length === 2",
        "both groups",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let text: String = eval(
        &page,
        "(() => {
            document.querySelector('.cleanup-group button').click();
            return document.getElementById('cleanup-list').textContent;
        })()",
    )
    .await;
    assert!(text.contains("replaced by 2.0.0"), "{text}");
    assert!(text.contains("brand new"), "{text}");

    server_handle.abort();
    browser_handle.abort();
}

/// The first import takes a while on a long history. Until it is done the
/// counts are partial, and after a failed one they stop growing.
#[tokio::test]
#[serial]
async fn browser_says_when_the_import_is_running_or_failing() {
    skip_without_chrome!();
    let tmp = tempfile::TempDir::new().unwrap();
    let (base_url, server_handle) = start_test_server(vec![tmp.path().to_path_buf()]).await;
    let (browser, browser_handle) = launch_browser().await;
    let loads =
        "{ loads: 0, sessions: 0, by_harness: {}, skills: [], recent: [], scan: window.scan }";
    let script = format!(
        "window.scan = {{ complete: false, last_error: null }}; {}",
        stub("/api/metrics/loads", loads)
    );
    let page = open_with(&browser, &base_url, &script).await;
    wait_for_condition(
        &page,
        "document.getElementById('headline').textContent === 'Reading past sessions'",
        "the import to be named",
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    // Without the 30-second timer, which the stub holds.
    page.evaluate("window.scan = { complete: true, last_error: 'disk full' }; 0")
        .await
        .unwrap();
    wait_for_condition(
        &page,
        "document.getElementById('notice').textContent.includes('disk full')
            && document.getElementById('headline').textContent === 'No skill loads recorded yet'",
        "the early refresh to show the failure",
        Duration::from_secs(10),
    )
    .await
    .unwrap();

    server_handle.abort();
    browser_handle.abort();
}
