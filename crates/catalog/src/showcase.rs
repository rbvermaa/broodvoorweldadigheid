use std::collections::BTreeMap;

use domain::ProductId;
use sqlx::PgConnection;

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Loaf,
    Crumb,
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
    pub taste: String,
    pub texture: String,
    pub loaf: bool,
    pub crumb: bool,
}

pub async fn for_products(
    conn: &mut PgConnection,
    ids: &[ProductId],
) -> Result<BTreeMap<ProductId, Showcase>, Error> {
    let ids = ids.iter().map(|id| id.get()).collect::<Vec<_>>();
    Ok(sqlx::query!(
        r#"SELECT p.id, p.taste_nl, p.texture_nl,
            EXISTS (SELECT FROM product_photo f WHERE f.product_id = p.id AND f.kind = 'loaf') AS "loaf!",
            EXISTS (SELECT FROM product_photo f WHERE f.product_id = p.id AND f.kind = 'crumb') AS "crumb!"
        FROM product p WHERE p.id = ANY($1)"#,
        &ids
    ).fetch_all(conn).await?.into_iter().map(|r| (ProductId::new(r.id), Showcase {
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
    sqlx::query!(
        "INSERT INTO product_photo (product_id, kind, large, small) VALUES ($1, $2, $3, $4)
         ON CONFLICT (product_id, kind) DO UPDATE SET large = EXCLUDED.large, small = EXCLUDED.small",
        id.get(), kind.slug(), large, small
    ).execute(conn).await?;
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
