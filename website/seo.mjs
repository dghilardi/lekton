export const defaultSiteUrl = 'https://dghilardi.github.io/lekton/';

export function normalizeSiteUrl(value = defaultSiteUrl) {
  const url = new URL(value);
  if (url.protocol !== 'https:' || url.username || url.password || url.search || url.hash) {
    throw new Error('Website URL must be an absolute HTTPS URL without credentials, query or fragment');
  }
  url.pathname = url.pathname.replace(/\/?$/, '/');
  return url.href;
}

export function createSeo(path, { title, description }, siteUrl) {
  const home = normalizeSiteUrl(siteUrl);
  const canonicalUrl = new URL(path, home).href;
  const structuredData = {
    '@context': 'https://schema.org',
    '@graph': [
      { '@type': 'WebSite', '@id': `${home}#website`, name: 'Lekton', url: home, inLanguage: 'en' },
      {
        '@type': 'WebPage', '@id': `${canonicalUrl}#webpage`, url: canonicalUrl,
        name: title, description, inLanguage: 'en',
        isPartOf: { '@id': `${home}#website` }, about: { '@id': `${home}#software` },
      },
      {
        '@type': 'SoftwareApplication', '@id': `${home}#software`, name: 'Lekton',
        applicationCategory: 'DeveloperApplication',
        url: home, sameAs: 'https://github.com/dghilardi/lekton',
        releaseNotes: 'https://github.com/dghilardi/lekton/releases',
        license: 'https://github.com/dghilardi/lekton/blob/main/LICENSE',
      },
    ],
  };
  return {
    canonicalUrl,
    shareImageUrl: new URL('assets/social.png', home).href,
    // JSON-LD is script content, not HTML text. Prevent a literal '<' ending the script.
    structuredData: JSON.stringify(structuredData).replace(/</g, '\\u003c'),
  };
}
