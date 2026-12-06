UPDATE bookmarks
SET metadata_status = 'PENDING',
    metadata_attempts = 0,
    metadata_started_at = NULL,
    metadata_error = NULL
WHERE normalized_domain = 'instagram.com'
  AND item_type = 'LINK'
  AND deleted_at IS NULL
  AND metadata_status IN ('COMPLETED', 'FAILED')
  AND nullif(thumbnail_url, '') IS NULL
  AND raw_url ~* '^https?://(www\.)?instagram\.com/(p|reel|reels|tv)/[^/?#]+';
