//! Papers tracked for citation monitoring.

use crate::models::Paper;
use crate::TomeResult;
use rusqlite::Connection;

/// Persistent citation tracker.
pub struct CitationTracker {
    conn: std::sync::Mutex<Connection>,
}

impl CitationTracker {
    /// Opens or creates the citation database.
    pub fn open(db_path: &std::path::Path) -> TomeResult<Self> {
        let conn = Connection::open(db_path)?;
        let ct = Self {
            conn: std::sync::Mutex::new(conn),
        };
        ct.init_schema()?;
        Ok(ct)
    }

    pub fn open_in_memory() -> TomeResult<Self> {
        let conn = Connection::open_in_memory()?;
        let ct = Self {
            conn: std::sync::Mutex::new(conn),
        };
        ct.init_schema()?;
        Ok(ct)
    }

    fn init_schema(&self) -> TomeResult<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS tracked_papers (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                doi TEXT,
                year INTEGER,
                citation_count INTEGER DEFAULT 0,
                last_checked TEXT,
                metadata_json TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_papers_doi ON tracked_papers(doi);",
        )?;
        Ok(())
    }

    /// Track a paper for citation monitoring.
    pub fn track_paper(&self, paper: &Paper) -> TomeResult<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "INSERT INTO tracked_papers (id, title, doi, year, citation_count)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET title=excluded.title,
                 doi=COALESCE(excluded.doi, doi),
                 year=COALESCE(excluded.year, year),
                 citation_count=COALESCE(excluded.citation_count, citation_count)",
            rusqlite::params![
                paper.id,
                paper.title,
                paper.doi,
                paper.year,
                paper.citation_count
            ],
        )?;
        Ok(())
    }

    /// Get all tracked papers.
    pub fn tracked_papers(&self) -> TomeResult<Vec<(String, String, Option<u32>)>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, title, citation_count FROM tracked_papers ORDER BY citation_count DESC",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(crate::TomeError::Cache)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Paper, PaperSource};

    fn test_paper(id: &str, title: &str) -> Paper {
        Paper {
            id: id.to_string(),
            title: title.to_string(),
            authors: vec![],
            abstract_text: None,
            year: Some(2024),
            doi: Some(format!("10.1234/{id}")),
            url: None,
            source: PaperSource::SemanticScholar,
            citation_count: Some(42),
            pdf_url: None,
        }
    }

    #[test]
    fn track_and_list_papers() {
        let ct = CitationTracker::open_in_memory().unwrap();
        ct.track_paper(&test_paper("p1", "Transformers")).unwrap();
        ct.track_paper(&test_paper("p2", "BERT")).unwrap();
        let papers = ct.tracked_papers().unwrap();
        assert_eq!(papers.len(), 2);
    }

    #[test]
    fn upsert_updates_existing_paper() {
        let ct = CitationTracker::open_in_memory().unwrap();
        ct.track_paper(&test_paper("p1", "Original Title")).unwrap();

        // Track same paper ID with updated title
        let updated = Paper {
            id: "p1".to_string(),
            title: "Updated Title".to_string(),
            authors: vec![],
            abstract_text: None,
            year: Some(2025),
            doi: Some("10.1234/p1".to_string()),
            url: None,
            source: PaperSource::SemanticScholar,
            citation_count: Some(100),
            pdf_url: None,
        };
        ct.track_paper(&updated).unwrap();

        let papers = ct.tracked_papers().unwrap();
        assert_eq!(papers.len(), 1, "upsert should not create duplicate");
        assert_eq!(papers[0].1, "Updated Title");
        assert_eq!(papers[0].2, Some(100));
    }

    #[test]
    fn tracked_papers_ordered_by_citation_count() {
        let ct = CitationTracker::open_in_memory().unwrap();

        let mut low = test_paper("low", "Low Citations");
        low.citation_count = Some(5);
        let mut high = test_paper("high", "High Citations");
        high.citation_count = Some(500);
        let mut mid = test_paper("mid", "Mid Citations");
        mid.citation_count = Some(50);

        ct.track_paper(&low).unwrap();
        ct.track_paper(&high).unwrap();
        ct.track_paper(&mid).unwrap();

        let papers = ct.tracked_papers().unwrap();
        assert_eq!(papers[0].0, "high");
        assert_eq!(papers[1].0, "mid");
        assert_eq!(papers[2].0, "low");
    }

    #[test]
    fn track_paper_upsert_keeps_known_fields_the_new_record_lacks() {
        let ct = CitationTracker::open_in_memory().unwrap();
        ct.track_paper(&test_paper("p1", "A")).unwrap();
        let sparse = Paper {
            doi: None,
            year: None,
            citation_count: None,
            ..test_paper("p1", "A again")
        };
        ct.track_paper(&sparse).unwrap();
        let conn = ct.conn.lock().unwrap();
        let (doi, year, count): (Option<String>, Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT doi, year, citation_count FROM tracked_papers WHERE id = 'p1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(doi.as_deref(), Some("10.1234/p1"));
        assert_eq!(year, Some(2024));
        assert_eq!(count, Some(42));
    }
}
