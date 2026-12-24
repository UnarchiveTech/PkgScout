use std::{
    borrow::{Borrow, Cow},
    hash::Hash,
    io,
    io::{Read, Seek},
    iter::Map,
};

use compact_str::CompactString;
use indexmap::{IndexMap, map::Iter};
use msi::{Package, Select};
use tracing::debug;

use super::PROPERTY;

/// Represents the `Property` table from a Windows Installer (MSI) database.
///
/// This table stores key-value pairs where the key is the property name and the value is the
/// corresponding property value. It provides convenient methods to load, query, and iterate over
/// properties defined in the MSI.
///
/// For more details, see the [Microsoft documentation on the Property Table].
///
/// [Microsoft documentation on the Property Table]: https://learn.microsoft.com/windows/win32/msi/property-table
#[derive(Clone, Debug)]
pub struct PropertyTable(IndexMap<CompactString, CompactString>);

impl PropertyTable {
    /// Creates a new [`PropertyTable`] by reading all properties from the given MSI package.
    ///
    /// This function queries the `Property` table in the MSI database and collects all
    /// `(Property, Value)` pairs into a [`PropertyTable`].
    pub fn new<R: Read + Seek>(msi: &mut Package<R>) -> io::Result<Self> {
        const VALUE: &str = "Value";

        Ok(msi
            .select_rows(Select::table(PROPERTY).columns(&[PROPERTY, VALUE]))?
            .filter_map(|row| {
                if row.len() < 2 {
                    return None;
                }
                row[0]
                    .as_str()
                    .map(CompactString::from)
                    .zip(row[1].as_str().map(CompactString::from))
            })
            .inspect(|(property, value)| debug!(%property, %value))
            .collect())
    }

    /// Returns a reference to the value corresponding to the given property name.
    ///
    /// The key may be any borrowed form of the map's key type, but [`Hash`] and [`Eq`] on the
    /// borrowed form *must* match those for the key type.
    pub fn get<Q>(&self, property: &Q) -> Option<&str>
    where
        CompactString: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.get(property).map(CompactString::as_str)
    }

    /// An iterator visiting all property-value pairs in their order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.into_iter()
    }

    /// Expands `[Property]` references in a [Formatted] string using this table.
    ///
    /// References to unknown properties and unclosed brackets are left verbatim. Substituted
    /// values are not expanded again, so a property that references itself cannot loop forever.
    ///
    /// [Formatted]: https://learn.microsoft.com/windows/win32/msi/formatted
    pub fn format<'a>(&self, value: &'a str) -> Cow<'a, str> {
        const MAX_FORMATTED_LEN: usize = 64 * 1024;
        if !value.contains('[') {
            return Cow::Borrowed(value);
        }
        let mut out = String::with_capacity(value.len());
        let mut rest = value;
        let mut changed = false;

        while let Some(start) = rest.find('[') {
            let Some(rel_end) = rest[start..].find(']') else {
                break;
            };
            let end = start + rel_end;
            let key = &rest[start + 1..end];
            out.push_str(&rest[..start]);
            if let Some(property_value) = self.get(key) {
                changed = true;
                let remaining = MAX_FORMATTED_LEN.saturating_sub(out.len());
                if property_value.len() <= remaining {
                    out.push_str(property_value);
                } else {
                    let cut = property_value.floor_char_boundary(remaining);
                    out.push_str(&property_value[..cut]);
                    return Cow::Owned(out);
                }
            } else {
                out.push_str(&rest[start..=end]);
            }
            rest = &rest[end + 1..];
            if out.len() >= MAX_FORMATTED_LEN {
                return Cow::Owned(out);
            }
        }

        if !changed {
            return Cow::Borrowed(value);
        }
        out.push_str(rest);
        Cow::Owned(out)
    }
}

impl<A, B> FromIterator<(A, B)> for PropertyTable
where
    A: Into<CompactString>,
    B: Into<CompactString>,
{
    fn from_iter<T>(iter: T) -> Self
    where
        T: IntoIterator<Item = (A, B)>,
    {
        Self(
            iter.into_iter()
                .map(|(property, value)| (property.into(), value.into()))
                .collect(),
        )
    }
}

impl<'a> IntoIterator for &'a PropertyTable {
    type Item = (&'a str, &'a str);

    type IntoIter = Map<
        Iter<'a, CompactString, CompactString>,
        fn((&'a CompactString, &'a CompactString)) -> (&'a str, &'a str),
    >;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0
            .iter()
            .map(|(property, value)| (property.as_str(), value.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::PropertyTable;

    #[rstest]
    #[case::no_reference("MyApp", "MyApp")]
    #[case::whole_value("[AppName]", "My App")]
    #[case::within_value("Vendor [AppName] 2", "Vendor My App 2")]
    #[case::multiple_references(r"[Vendor]\[AppName]", r"Vendor\My App")]
    #[case::unknown_property("[Unknown]", "[Unknown]")]
    #[case::unknown_then_known("[Unknown] [AppName]", "[Unknown] My App")]
    #[case::unclosed_bracket("[AppName", "[AppName")]
    #[case::self_reference("[Recursive]", "[Recursive]")]
    fn format(#[case] value: &str, #[case] expected: &str) {
        let property_table = PropertyTable::from_iter([
            ("AppName", "My App"),
            ("Vendor", "Vendor"),
            ("Recursive", "[Recursive]"),
        ]);

        assert_eq!(property_table.format(value), expected);
    }
}
