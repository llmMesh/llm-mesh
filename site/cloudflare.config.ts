import { defineConfig } from 'cf/config';

export default defineConfig({
  worker: {
    name: 'llm-mesh-docs',
    compatibilityDate: '2027-01-01',
    domains: ['llmmesh.app'],
    assets: { notFoundHandling: '404-page' },
  },
});
