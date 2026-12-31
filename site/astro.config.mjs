import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

const repo = 'https://github.com/llmMesh/llm-mesh';

export default defineConfig({
  site: 'https://llmmesh.github.io',
  base: '/llm-mesh',
  integrations: [
    starlight({
      title: 'LLM Mesh',
      description: 'Share the AI models on your computers with friends, with no server in between.',
      logo: { src: './src/assets/logo.svg', alt: '' },
      favicon: '/favicon.svg',
      social: [{ icon: 'github', label: 'GitHub', href: repo }],
      editLink: { baseUrl: `${repo}/edit/main/site/` },
      customCss: [
        '@fontsource-variable/inter',
        '@fontsource-variable/jetbrains-mono',
        './src/styles/paper.css',
      ],
      sidebar: [
        {
          label: 'Start here',
          items: ['start/getting-started', 'start/friends'],
        },
        {
          label: 'Guides',
          items: [
            'guides/engines',
            'guides/server',
            'guides/clients',
            'guides/activity',
            'guides/settings',
            'guides/privacy',
            'guides/troubleshooting',
          ],
        },
        {
          label: 'Under the hood',
          items: [
            'internals/how-it-works',
            'internals/connections',
            'internals/routing',
            'internals/api',
            'internals/building',
          ],
        },
      ],
    }),
  ],
});
