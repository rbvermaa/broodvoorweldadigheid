use std::collections::BTreeMap;

use domain::{ProductId, RecipeId};
use sqlx::PgConnection;

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Loaf,
    Crumb,
}

/// Top-left origin and extents in ten-thousandths of the uncropped image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for Crop {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 10_000,
            height: 10_000,
        }
    }
}

impl Crop {
    #[must_use]
    pub const fn valid(self) -> bool {
        self.x >= 0
            && self.y >= 0
            && self.width > 0
            && self.height > 0
            && self.width <= 10_000 - self.x
            && self.height <= 10_000 - self.y
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhotoEdit {
    pub revision: i64,
    pub crop: Crop,
}

impl Kind {
    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "loaf" => Some(Self::Loaf),
            "crumb" => Some(Self::Crumb),
            _ => None,
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Loaf => "loaf",
            Self::Crumb => "crumb",
        }
    }
}

#[derive(Debug, Default)]
pub struct Showcase {
    pub recipe_id: Option<RecipeId>,
    pub taste: String,
    pub texture: String,
    pub loaf: Option<i64>,
    pub crumb: Option<i64>,
}

pub async fn for_products(
    conn: &mut PgConnection,
    ids: &[ProductId],
) -> Result<BTreeMap<ProductId, Showcase>, Error> {
    let ids = ids.iter().map(|id| id.get()).collect::<Vec<_>>();
    Ok(sqlx::query!(
        r#"SELECT p.id, p.recipe_id, p.taste_nl, p.texture_nl,
            (SELECT revision FROM product_photo f WHERE f.product_id = p.id AND f.kind = 'loaf') AS "loaf?",
            (SELECT revision FROM product_photo f WHERE f.product_id = p.id AND f.kind = 'crumb') AS "crumb?"
        FROM product p WHERE p.id = ANY($1)"#,
        &ids
    ).fetch_all(conn).await?.into_iter().map(|r| (ProductId::new(r.id), Showcase {
        recipe_id: r.recipe_id.map(RecipeId::new),
        taste: r.taste_nl, texture: r.texture_nl, loaf: r.loaf, crumb: r.crumb
    })).collect())
}

pub async fn describe(
    conn: &mut PgConnection,
    id: ProductId,
    taste: &str,
    texture: &str,
) -> Result<(), Error> {
    if taste.chars().count() > 120 || texture.chars().count() > 120 {
        return Err(Error::Invalid("tasting notes"));
    }
    let changed = sqlx::query!(
        "UPDATE product SET taste_nl = $2, texture_nl = $3 WHERE id = $1",
        id.get(),
        taste,
        texture
    )
    .execute(conn)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

pub async fn save_photo(
    conn: &mut PgConnection,
    id: ProductId,
    kind: Kind,
    large: &[u8],
    small: &[u8],
) -> Result<(), Error> {
    save_cropped_photo(conn, id, kind, large, small, None, Crop::default()).await
}

/// For a partial crop, supply the cleaned, uncropped JPEG as `source`.
pub async fn save_cropped_photo(
    conn: &mut PgConnection,
    id: ProductId,
    kind: Kind,
    large: &[u8],
    small: &[u8],
    source: Option<&[u8]>,
    crop: Crop,
) -> Result<(), Error> {
    if !crop.valid() || (crop != Crop::default() && source.is_none()) {
        return Err(Error::Invalid("photo crop"));
    }
    let source = source.filter(|_| crop != Crop::default());
    sqlx::query!(
        "INSERT INTO product_photo
            (product_id, kind, large, small, source, crop_x, crop_y, crop_width, crop_height)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (product_id, kind) DO UPDATE SET
            large = EXCLUDED.large, small = EXCLUDED.small, source = EXCLUDED.source,
            crop_x = EXCLUDED.crop_x, crop_y = EXCLUDED.crop_y,
            crop_width = EXCLUDED.crop_width, crop_height = EXCLUDED.crop_height,
            revision = DEFAULT",
        id.get(),
        kind.slug(),
        large,
        small,
        source,
        crop.x,
        crop.y,
        crop.width,
        crop.height,
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn photo_edits(
    conn: &mut PgConnection,
    id: ProductId,
) -> Result<BTreeMap<Kind, PhotoEdit>, Error> {
    sqlx::query!(
        "SELECT kind, revision, crop_x, crop_y, crop_width, crop_height
         FROM product_photo WHERE product_id = $1",
        id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        let kind = Kind::parse(&row.kind).ok_or_else(|| Error::Corrupt("photo kind".into()))?;
        let crop = Crop {
            x: row.crop_x,
            y: row.crop_y,
            width: row.crop_width,
            height: row.crop_height,
        };
        Ok((
            kind,
            PhotoEdit {
                revision: row.revision,
                crop,
            },
        ))
    })
    .collect()
}

/// The private image for the staff editor, only for the revision being edited.
pub async fn photo_source(
    conn: &mut PgConnection,
    id: ProductId,
    kind: Kind,
    revision: i64,
) -> Result<Vec<u8>, Error> {
    sqlx::query_scalar!(
        r#"SELECT coalesce(source, large) AS "photo!" FROM product_photo
            WHERE product_id = $1 AND kind = $2 AND revision = $3"#,
        id.get(),
        kind.slug(),
        revision,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)
}

/// For a full reset, pass the uncropped source as `large`.
pub async fn recrop(
    conn: &mut PgConnection,
    id: ProductId,
    kind: Kind,
    revision: i64,
    large: &[u8],
    small: &[u8],
    crop: Crop,
) -> Result<(), Error> {
    if !crop.valid() {
        return Err(Error::Invalid("photo crop"));
    }
    let changed = sqlx::query!(
        "UPDATE product_photo SET large = $4, small = $5,
            source = CASE WHEN $10 THEN NULL ELSE coalesce(source, large) END,
            crop_x = $6, crop_y = $7, crop_width = $8, crop_height = $9, revision = DEFAULT
         WHERE product_id = $1 AND kind = $2 AND revision = $3",
        id.get(),
        kind.slug(),
        revision,
        large,
        small,
        crop.x,
        crop.y,
        crop.width,
        crop.height,
        crop == Crop::default(),
    )
    .execute(conn)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

pub async fn remove_photo(conn: &mut PgConnection, id: ProductId, kind: Kind) -> Result<(), Error> {
    sqlx::query!(
        "DELETE FROM product_photo WHERE product_id = $1 AND kind = $2",
        id.get(),
        kind.slug()
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn photo(
    conn: &mut PgConnection,
    id: ProductId,
    kind: Kind,
    size: &str,
) -> Result<Vec<u8>, Error> {
    let small = match size {
        "small" => true,
        "large" => false,
        _ => return Err(Error::NotFound),
    };
    sqlx::query_scalar!(
        r#"SELECT CASE WHEN $3 THEN small ELSE large END AS "photo!"
        FROM product_photo WHERE product_id = $1 AND kind = $2"#,
        id.get(),
        kind.slug(),
        small
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)
}
