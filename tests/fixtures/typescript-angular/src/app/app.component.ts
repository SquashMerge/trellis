import { HeroService } from '@app/hero.service';

export class AppComponent {
  title = 'app';

  constructor(private readonly heroes: HeroService = new HeroService()) {}

  names(): string[] {
    return this.heroes.list().map((hero) => hero.name);
  }

  async lazy(): Promise<number> {
    const { LazyModule } = await import('./lazy/lazy.module');
    return new LazyModule().answer();
  }
}
