//! Leptos components for the skrills dashboard.

use leptos::prelude::*;

/// Main dashboard application component.
#[component]
pub fn App() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="UTF-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1.0"/>
                <title>"Skrills Dashboard"</title>
                <link rel="icon" type="image/png" href="/static/mascot.png"/>
                <link rel="stylesheet" href="/static/style.css"/>
            </head>
            <body>
                <Dashboard/>
                // Loaded by URL so the CSP can forbid inline script.
                <script src="/static/dashboard.js"></script>
            </body>
        </html>
    }
}

/// Dashboard layout. Source order is reading order on a phone; wide screens
/// stack the ranking, cleanup and installed skills, with `.side` beside them.
#[component]
pub fn Dashboard() -> impl IntoView {
    view! {
        <header>
            <div class="site">
                <img src="/static/mascot.png" alt="" width="40" height="40"/>
                <h1>"Skrills"</h1>
            </div>
            <p class="headline" id="headline">"Reading skill loads"</p>
            <p class="status">
                <span id="skills-used"></span>
                "Updated "<span id="last-update">"-"</span>
            </p>
            <p class="notice" id="notice" role="status" hidden></p>
            <div class="filters" id="filters" role="group" aria-label="Show loads from" hidden></div>
        </header>

        <main>
            <LoadsPanel/>
            <div class="side">
                <ActivityPanel/>
                <McpServersPanel/>
            </div>
            <CleanupPanel/>
            <SkillsPanel/>
        </main>

        <footer>
            <p>"A skill counts once while it stays in context, and again if it is loaded after dropping out. This page refreshes every 30 seconds."</p>
        </footer>
    }
}

/// Skills ranked by how often they were loaded.
#[component]
pub fn LoadsPanel() -> impl IntoView {
    view! {
        <section class="panel loads-panel">
            <h2>"Most loaded"</h2>
            <div id="loads-content">
                <p class="empty">"Reading skill loads"</p>
            </div>
            <button id="loads-more" class="more" type="button" hidden></button>
        </section>
    }
}

/// Loads and other events, newest first, grouped by day.
#[component]
pub fn ActivityPanel() -> impl IntoView {
    view! {
        <section class="panel activity-panel">
            <h2>"Recent"</h2>
            <div class="activity-list" id="activity-list">
                <p class="empty">"Nothing recorded yet"</p>
            </div>
            <button id="activity-more" class="more" type="button" hidden>"Show more"</button>
        </section>
    }
}

/// MCP servers panel.
#[component]
pub fn McpServersPanel() -> impl IntoView {
    view! {
        <section class="panel mcp-panel">
            <h2>"MCP servers "<span class="count" id="mcp-count"></span></h2>
            <div id="mcp-list">
                <p class="empty">"Reading MCP servers"</p>
            </div>
        </section>
    }
}

/// Skills that could be removed, by reason. Hidden when there are none.
#[component]
pub fn CleanupPanel() -> impl IntoView {
    view! {
        <section class="panel cleanup-panel" id="cleanup" hidden>
            <h2>"Cleanup "<span class="count" id="cleanup-count"></span></h2>
            <p class="intro" id="cleanup-intro"></p>
            <ul id="cleanup-list"></ul>
            <p class="intro">
                "Nothing is removed from this page. On this machine, "
                <code>"skrills prune --suggest"</code>
                " lists the unused skills it can delete, and "
                <code>"skrills prune --apply"</code>
                " deletes them after taking a snapshot. Skills that belong to a plugin go when you update or uninstall the plugin."
            </p>
        </section>
    }
}

/// Every discovered skill; selecting one opens its details in place.
#[component]
pub fn SkillsPanel() -> impl IntoView {
    view! {
        <section class="panel skills-panel">
            <div class="panel-header">
                <h2>"Installed skills "<span class="count" id="skill-count"></span></h2>
                <button id="sort-btn" type="button">"Sort: Discovery"</button>
            </div>
            <ul class="skill-list" id="skill-list">
                <li class="empty">"Reading skills"</li>
            </ul>
            <button id="skills-more" class="more" type="button" hidden></button>
        </section>
    }
}

/// The dashboard script, served at `/static/dashboard.js`.
pub(crate) const DASHBOARD_JS: &str = include_str!("dashboard.js");

/// Render the full dashboard HTML as a string for SSR.
pub fn render_dashboard() -> String {
    use leptos::tachys::view::RenderHtml;
    let view = App();
    // App component already renders <!DOCTYPE html>, so no prefix needed.
    view.to_html()
}

#[cfg(test)]
mod tests {
    use super::render_dashboard;

    /// A phone shows the panels in source order: usage first, and the list of
    /// every installed skill, by far the longest, last.
    #[test]
    fn dashboard_reads_usage_first_and_installed_skills_last() {
        let html = render_dashboard();
        let at = |class: &str| {
            html.find(class)
                .unwrap_or_else(|| panic!("{class} missing from dashboard"))
        };
        let order = [
            at("panel loads-panel"),
            at("panel activity-panel"),
            at("panel mcp-panel"),
            at("panel cleanup-panel"),
            at("panel skills-panel"),
        ];
        assert!(order.is_sorted(), "unexpected panel order: {order:?}");
    }
}
