//! A record whose data fields no method reads together: `name` and `size` fall into two groups whatever the callable `render` is.

/// A sized name with the function that renders it.
pub struct Label<R>
where
    R: Clone,
{
    name: String,
    size: usize,
    render: R,
}

impl<R: Fn(&str) -> String> Label<R> {
    /// The name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The size.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The rendered text.
    pub fn render(&self, text: &str) -> String {
        (self.render)(text)
    }
}
