UPDATE bookmarks
SET metadata_status = 'PENDING',
    metadata_attempts = 0,
    metadata_started_at = NULL,
    metadata_error = NULL
WHERE normalized_domain = 'instagram.com'
  AND item_type = 'LINK'
  AND deleted_at IS NULL
  AND metadata_status IN ('COMPLETED', 'FAILED')
  AND raw_url ~* '^https?://(www\.)?instagram\.com/(p|reel|reels|tv)/[^/?#]+'
  AND thumbnail_url ~* '^https://[^/]+\.(cdninstagram\.com|fbcdn\.net)/'
  AND (strpos(thumbnail_url, '&amp;') > 0 OR title LIKE '%Instagram photos and videos');
