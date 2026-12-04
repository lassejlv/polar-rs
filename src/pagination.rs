//! Paged list responses.

use serde::{Deserialize, Serialize};

/// One page of a list endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListResource<T> {
    /// The items on this page.
    pub items: Vec<T>,
    /// Where this page is in the list.
    pub pagination: Pagination,
}

/// Where a page is in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Pagination {
    /// Items in the whole list.
    pub total_count: i64,
    /// The number of the last page.
    pub max_page: i64,
}

/// One page of a list endpoint that pages with a cursor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CursorListResource<T> {
    /// The items on this page.
    pub items: Vec<T>,
    /// Whether there are more items.
    pub pagination: CursorPagination,
}

/// Whether a cursor-paged list has more items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CursorPagination {
    /// Whether there is a next page.
    pub has_next_page: bool,
}
